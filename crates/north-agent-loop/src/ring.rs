//! Event- and byte-bounded per-execution observation ring buffer and immutable
//! terminal completion state.
//!
//! Observers never block execution. Both event count and aggregate retained
//! bytes are strictly enforced; when either bound fills, oldest records are
//! evicted and lagging cursors observe `gap = true`. Terminal results are
//! immutable for their entire retention lifetime so every caller querying a
//! retained execution receives the exact same outcome or error.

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

struct RingEntry {
    access: Option<north_tools::ToolAccess>,
    record: ObservationRecord,
    bytes: usize,
}

struct RingState {
    usage: crate::outcome::ExecutionUsage,
    phase: ExecutionPhase,
    next_seq: u64,
    capacity: usize,
    max_bytes: usize,
    retained_bytes: usize,
    events: VecDeque<RingEntry>,
    stream_gap: bool,
    terminal: Option<Result<RunOutcome, LoopError>>,
}

impl ExecutionRecord {
    /// Creates a fresh observation record in `Pending` phase with strict event
    /// count and byte budgets.
    pub(crate) fn new(
        id: LoopExecutionId,
        conversation: ConversationId,
        capacity: usize,
        max_bytes: usize,
    ) -> Self {
        Self {
            id,
            conversation,
            state: Mutex::new(RingState {
                phase: ExecutionPhase::Pending,
                next_seq: 1,
                capacity: capacity.max(1),
                max_bytes: max_bytes.max(256),
                retained_bytes: 0,
                events: VecDeque::new(),
                stream_gap: false,
                terminal: None,
                usage: crate::ExecutionUsage::default(),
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
        Self::status(&guard)
    }

    pub(crate) fn update_usage(&self, usage: &crate::outcome::ExecutionUsage) {
        if let Ok(mut guard) = self.state.lock() {
            guard.usage.clone_from(usage);
        }
    }

    fn status(guard: &RingState) -> Option<RunTermination> {
        match guard.terminal.as_ref()? {
            Ok(outcome) => Some(outcome.termination),
            Err(error) => Some(match error {
                LoopError::Cancelled | LoopError::ShuttingDown => RunTermination::Cancelled,
                LoopError::DeadlineExceeded => RunTermination::DeadlineExceeded,
                LoopError::HistoryLimit => RunTermination::HistoryLimit,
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

    pub(crate) fn progress(&self, access: north_tools::ToolAccess, event: ObservationEvent) {
        if let Ok(mut guard) = self.state.lock() {
            guard.append(event, Some(access));
        }
    }

    /// Publishes the immutable terminal outcome or error and wakes all waiters.
    pub(crate) fn finish(&self, result: Result<RunOutcome, LoopError>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.phase = ExecutionPhase::Terminal;
            if let Ok(outcome) = &result {
                guard.push(ObservationEvent::Terminal {
                    outcome: Box::new(outcome.clone()),
                });
            }
            guard.terminal = Some(result);
        }
        self.terminal.notify_waiters();
    }

    /// Clones the terminal `RunOutcome` if already finished with `Ok`.
    pub(crate) fn terminal_outcome(&self) -> Option<RunOutcome> {
        let guard = self.state.lock().ok()?;
        match guard.terminal.as_ref()? {
            Ok(outcome) => Some(outcome.clone()),
            Err(_) => None,
        }
    }

    /// Awaits terminal completion, returning an immutable clone of the settled
    /// `RunOutcome` or `LoopError`.
    pub(crate) async fn wait(&self) -> Result<RunOutcome, LoopError> {
        loop {
            let notified = self.terminal.notified();
            if let Some(done) = self.read_terminal() {
                return done;
            }
            notified.await;
        }
    }

    fn read_terminal(&self) -> Option<Result<RunOutcome, LoopError>> {
        let guard = self.state.lock().ok()?;
        guard.terminal.clone()
    }

    /// Reads one bounded observation page starting strictly after `request.after`.
    pub(crate) fn read_page(&self, request: ObserveRequest) -> ObservationPage {
        let Ok(guard) = self.state.lock() else {
            return ObservationPage {
                usage: crate::ExecutionUsage::default(),
                termination: None,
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
        let earliest = guard.events.front().map(|entry| entry.record.cursor);
        let evicted_gap = match (request.after, earliest) {
            (Some(after), Some(first)) => first.get() > after.get().saturating_add(1),
            (None, Some(first)) => first.get() > 1,
            _ => false,
        };
        let limit = request.limit.clamp(1, guard.capacity);
        let entries: Vec<_> = guard
            .events
            .iter()
            .filter(|entry| {
                request
                    .after
                    .is_none_or(|after| entry.record.cursor > after)
            })
            .take(limit)
            .map(|entry| (entry.record.clone(), entry.access.clone()))
            .collect();
        let next_cursor = entries.last().map(|(rec, _)| rec.cursor).or(request.after);
        let outcome = match guard.terminal.as_ref() {
            Some(Ok(outcome)) => Some(outcome.clone()),
            _ => None,
        };
        let mut page = ObservationPage {
            usage: guard.usage.clone(),
            termination: Self::status(&guard),
            execution: self.id,
            conversation: self.conversation,
            phase: guard.phase,
            earliest_cursor: earliest,
            next_cursor,
            gap: evicted_gap || guard.stream_gap,
            events: Vec::new(),
            outcome,
        };
        drop(guard);
        for (record, access) in entries {
            if access.is_none_or(|grant| grant.permits_progress()) {
                page.events.push(record);
            } else {
                page.gap = true;
            }
        }
        page
    }
}

impl RingState {
    fn push(&mut self, event: ObservationEvent) {
        self.append(event, None);
    }
    fn append(&mut self, event: ObservationEvent, access: Option<north_tools::ToolAccess>) {
        let bytes = event_bytes(&event);
        let cursor = ObservationCursor::new(self.next_seq);
        self.next_seq = self.next_seq.saturating_add(1);
        if bytes > self.max_bytes {
            self.stream_gap = true;
            return;
        }
        while self.events.len() >= self.capacity
            || self.retained_bytes.saturating_add(bytes) > self.max_bytes
        {
            let Some(evicted) = self.events.pop_front() else {
                break;
            };
            self.retained_bytes = self.retained_bytes.saturating_sub(evicted.bytes);
        }
        self.retained_bytes = self.retained_bytes.saturating_add(bytes);
        self.events.push_back(RingEntry {
            access,
            record: ObservationRecord { cursor, event },
            bytes,
        });
    }
}

fn event_bytes(event: &ObservationEvent) -> usize {
    const FIXED: usize = 64;
    match event {
        ObservationEvent::ProvisionalTextDelta { text, .. }
        | ObservationEvent::ProvisionalReasoningDelta { text, .. } => {
            FIXED.saturating_add(text.len())
        }
        ObservationEvent::ToolProgress { message, .. } => FIXED.saturating_add(message.len()),
        ObservationEvent::ToolStarted { name, .. }
        | ObservationEvent::ProvisionalToolCallStarted { name, .. } => {
            FIXED.saturating_add(name.as_str().len())
        }
        ObservationEvent::InferenceStarted { execution, .. } => {
            FIXED.saturating_add(execution.as_str().len())
        }
        ObservationEvent::Terminal { outcome } => {
            128_usize.saturating_add(outcome.usage.attempts.len().saturating_mul(96))
        }
        ObservationEvent::PhaseChanged { .. }
        | ObservationEvent::RetryScheduled { .. }
        | ObservationEvent::RetryStarted { .. }
        | ObservationEvent::MessageCommitted { .. }
        | ObservationEvent::ToolSettled { .. }
        | ObservationEvent::PendingInputConsumed { .. }
        | ObservationEvent::UsageUpdated { .. } => FIXED,
    }
}
