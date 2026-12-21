//! Bounded per-execution observation ring buffer and terminal completion state.
//!
//! Observers never block execution. When bounded capacity fills, oldest records
//! are evicted and lagging cursors observe `gap = true`.

use crate::error::LoopError;
use crate::identity::{LoopExecutionId, ObservationCursor};
use crate::observe::{ObservationEvent, ObservationPage, ObservationRecord, ObserveRequest};
use crate::outcome::{ExecutionPhase, RunOutcome, RunTermination};
use north_conversations::ConversationId;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// Shared handle to one execution's bounded observation and terminal state.
pub(crate) struct ExecutionRecord {
    pub(crate) id: LoopExecutionId,
    pub(crate) conversation: ConversationId,
    state: Mutex<RingState>,
    terminal: Arc<Notify>,
}

enum TerminalState {
    Ok(RunOutcome),
    Err {
        primary: Option<LoopError>,
        fallback: ErrorCategory,
    },
}

#[derive(Clone, Copy)]
enum ErrorCategory {
    InvalidInput,
    InvalidDeliveryPolicy,
    UnknownAgent,
    MissingDefaultAgent,
    ConversationNotFound,
    ExecutionNotFound,
    ConversationUnavailable,
    AlreadySubmitted,
    InvalidHistory,
    InvalidModelResponse,
    DuplicateToolCall,
    ToolUnavailable,
    DisclosureDenied,
    HistoryLimit,
    RequestLimit,
    Capacity,
    PendingQueueFull,
    ShuttingDown,
    Cancelled,
    DeadlineExceeded,
    OutcomeUnknown,
}

impl ErrorCategory {
    fn from_error(error: &LoopError) -> Self {
        match error {
            LoopError::InvalidInput => Self::InvalidInput,
            LoopError::InvalidDeliveryPolicy => Self::InvalidDeliveryPolicy,
            LoopError::UnknownAgent => Self::UnknownAgent,
            LoopError::MissingDefaultAgent => Self::MissingDefaultAgent,
            LoopError::ConversationNotFound => Self::ConversationNotFound,
            LoopError::ExecutionNotFound => Self::ExecutionNotFound,
            LoopError::ConversationUnavailable => Self::ConversationUnavailable,
            LoopError::AlreadySubmitted => Self::AlreadySubmitted,
            LoopError::InvalidHistory => Self::InvalidHistory,
            LoopError::InvalidModelResponse => Self::InvalidModelResponse,
            LoopError::DuplicateToolCall => Self::DuplicateToolCall,
            LoopError::ToolUnavailable => Self::ToolUnavailable,
            LoopError::DisclosureDenied => Self::DisclosureDenied,
            LoopError::HistoryLimit => Self::HistoryLimit,
            LoopError::RequestLimit => Self::RequestLimit,
            LoopError::Capacity => Self::Capacity,
            LoopError::PendingQueueFull => Self::PendingQueueFull,
            LoopError::ShuttingDown => Self::ShuttingDown,
            LoopError::Cancelled => Self::Cancelled,
            LoopError::DeadlineExceeded => Self::DeadlineExceeded,
            LoopError::OutcomeUnknown
            | LoopError::ContinuityEvidence(_)
            | LoopError::Resolution(_)
            | LoopError::Discovery(_)
            | LoopError::Inference(_)
            | LoopError::ToolExecution(_)
            | LoopError::Storage(_) => Self::OutcomeUnknown,
        }
    }

    fn into_error(self) -> LoopError {
        match self {
            Self::InvalidInput => LoopError::InvalidInput,
            Self::InvalidDeliveryPolicy => LoopError::InvalidDeliveryPolicy,
            Self::UnknownAgent => LoopError::UnknownAgent,
            Self::MissingDefaultAgent => LoopError::MissingDefaultAgent,
            Self::ConversationNotFound => LoopError::ConversationNotFound,
            Self::ExecutionNotFound => LoopError::ExecutionNotFound,
            Self::ConversationUnavailable => LoopError::ConversationUnavailable,
            Self::AlreadySubmitted => LoopError::AlreadySubmitted,
            Self::InvalidHistory => LoopError::InvalidHistory,
            Self::InvalidModelResponse => LoopError::InvalidModelResponse,
            Self::DuplicateToolCall => LoopError::DuplicateToolCall,
            Self::ToolUnavailable => LoopError::ToolUnavailable,
            Self::DisclosureDenied => LoopError::DisclosureDenied,
            Self::HistoryLimit => LoopError::HistoryLimit,
            Self::RequestLimit => LoopError::RequestLimit,
            Self::Capacity => LoopError::Capacity,
            Self::PendingQueueFull => LoopError::PendingQueueFull,
            Self::ShuttingDown => LoopError::ShuttingDown,
            Self::Cancelled => LoopError::Cancelled,
            Self::DeadlineExceeded => LoopError::DeadlineExceeded,
            Self::OutcomeUnknown => LoopError::OutcomeUnknown,
        }
    }
}

struct RingState {
    phase: ExecutionPhase,
    next_seq: u64,
    capacity: usize,
    events: VecDeque<ObservationRecord>,
    stream_gap: bool,
    terminal: Option<TerminalState>,
}

impl ExecutionRecord {
    /// Creates a fresh observation record in `Pending` phase.
    pub(crate) fn new(id: LoopExecutionId, conversation: ConversationId, capacity: usize) -> Self {
        Self {
            id,
            conversation,
            state: Mutex::new(RingState {
                phase: ExecutionPhase::Pending,
                next_seq: 1,
                capacity: capacity.max(1),
                events: VecDeque::new(),
                stream_gap: false,
                terminal: None,
            }),
            terminal: Arc::new(Notify::new()),
        }
    }

    /// Current lifecycle phase.
    pub(crate) fn phase(&self) -> ExecutionPhase {
        self.state
            .lock()
            .map_or(ExecutionPhase::Terminal, |guard| guard.phase)
    }

    /// Terminal termination kind if already finished.
    pub(crate) fn termination(&self) -> Option<RunTermination> {
        let guard = self.state.lock().ok()?;
        match guard.terminal.as_ref()? {
            TerminalState::Ok(outcome) => Some(outcome.termination),
            TerminalState::Err { fallback, .. } => Some(match fallback {
                ErrorCategory::Cancelled | ErrorCategory::ShuttingDown => RunTermination::Cancelled,
                ErrorCategory::DeadlineExceeded => RunTermination::DeadlineExceeded,
                ErrorCategory::HistoryLimit => RunTermination::HistoryLimit,
                _ => RunTermination::Failed,
            }),
        }
    }

    /// Marks that live inference stream events were dropped before reaching
    /// the ring buffer.
    pub(crate) fn mark_stream_gap(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.stream_gap = true;
        }
    }

    /// Records a lifecycle phase transition and appends a `PhaseChanged` event.
    pub(crate) fn set_phase(&self, phase: ExecutionPhase) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.phase == phase {
                return;
            }
            guard.phase = phase;
            guard.push(ObservationEvent::PhaseChanged { phase });
        }
    }

    /// Appends one bounded observation event without blocking.
    pub(crate) fn emit(&self, event: ObservationEvent) {
        if let Ok(mut guard) = self.state.lock() {
            guard.push(event);
        }
    }

    /// Publishes the terminal outcome or error and wakes all waiters.
    pub(crate) fn finish(&self, result: Result<RunOutcome, LoopError>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.phase = ExecutionPhase::Terminal;
            match result {
                Ok(outcome) => {
                    guard.push(ObservationEvent::Terminal {
                        outcome: Box::new(outcome.clone()),
                    });
                    guard.terminal = Some(TerminalState::Ok(outcome));
                }
                Err(error) => {
                    let fallback = ErrorCategory::from_error(&error);
                    guard.terminal = Some(TerminalState::Err {
                        primary: Some(error),
                        fallback,
                    });
                }
            }
        }
        self.terminal.notify_waiters();
    }

    /// Clones the terminal `RunOutcome` if already finished with `Ok`.
    pub(crate) fn terminal_outcome(&self) -> Option<RunOutcome> {
        let guard = self.state.lock().ok()?;
        match guard.terminal.as_ref()? {
            TerminalState::Ok(outcome) => Some(outcome.clone()),
            TerminalState::Err { .. } => None,
        }
    }

    /// Awaits terminal completion, returning the exact primary `LoopError` or
    /// cloned `RunOutcome`.
    pub(crate) async fn wait(&self) -> Result<RunOutcome, LoopError> {
        loop {
            let notified = self.terminal.notified();
            if let Some(done) = self.take_terminal() {
                return done;
            }
            notified.await;
        }
    }

    fn take_terminal(&self) -> Option<Result<RunOutcome, LoopError>> {
        let mut guard = self.state.lock().ok()?;
        match guard.terminal.as_mut()? {
            TerminalState::Ok(outcome) => Some(Ok(outcome.clone())),
            TerminalState::Err { primary, fallback } => {
                Some(Err(primary.take().unwrap_or_else(|| fallback.into_error())))
            }
        }
    }

    /// Reads one bounded observation page starting strictly after `request.after`.
    pub(crate) fn read_page(&self, request: ObserveRequest) -> ObservationPage {
        let Ok(guard) = self.state.lock() else {
            return ObservationPage {
                execution: self.id,
                conversation: self.conversation,
                phase: ExecutionPhase::Terminal,
                earliest_cursor: None,
                next_cursor: request.after,
                gap: true,
                events: Vec::new(),
                outcome: None,
            };
        };
        let earliest = guard.events.front().map(|rec| rec.cursor);
        let evicted_gap = match (request.after, earliest) {
            (Some(after), Some(first)) => first.get() > after.get().saturating_add(1),
            (None, Some(first)) => first.get() > 1,
            _ => false,
        };
        let limit = request.limit.clamp(1, guard.capacity);
        let events: Vec<ObservationRecord> = guard
            .events
            .iter()
            .filter(|rec| request.after.is_none_or(|after| rec.cursor > after))
            .take(limit)
            .cloned()
            .collect();
        let next_cursor = events.last().map(|rec| rec.cursor).or(request.after);
        let outcome = match guard.terminal.as_ref() {
            Some(TerminalState::Ok(outcome)) => Some(outcome.clone()),
            _ => None,
        };
        ObservationPage {
            execution: self.id,
            conversation: self.conversation,
            phase: guard.phase,
            earliest_cursor: earliest,
            next_cursor,
            gap: evicted_gap || guard.stream_gap,
            events,
            outcome,
        }
    }
}

impl RingState {
    fn push(&mut self, event: ObservationEvent) {
        let cursor = ObservationCursor::new(self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        if self.events.len() >= self.capacity {
            let _ = self.events.pop_front();
        }
        self.events.push_back(ObservationRecord { cursor, event });
    }
}
