//! Bounded, prompt-free observability events and aggregate counters.
//!
//! Never stores raw prompts, credentials, opaque continuity tokens, or UI
//! types, and never serves as a source of truth for conversation state.

use norte_core::Usage;
use north_agent_loop::{ContextBudgetSnapshot, ContextStrategyKind};
use north_conversations::{ConversationId, SegmentId};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Maximum retained observability events inside one compaction engine.
const MAX_OBSERVATION_EVENTS: usize = 256;

/// Typed diagnostic event emitted by `north-compaction`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompactionEvent {
    /// Background preparation started upon reaching `prepare_at`.
    PreparationStarted {
        /// Target conversation.
        conversation: ConversationId,
        /// Observed segment.
        segment: SegmentId,
        /// Covered prefix length.
        covered_prefix_len: usize,
        /// Effective budget snapshot when triggered.
        budget: ContextBudgetSnapshot,
    },
    /// Prepared candidate passed validation and is retained.
    CandidateReady {
        /// Target conversation.
        conversation: ConversationId,
        /// Pre-allocated successor segment.
        successor: SegmentId,
        /// Compaction inference duration in milliseconds.
        duration_ms: u64,
        /// Compaction inference usage.
        usage: Usage,
    },
    /// Candidate was invalidated before commit.
    CandidateInvalidated {
        /// Target conversation.
        conversation: ConversationId,
        /// Short category reason (never raw history).
        reason: &'static str,
    },
    /// Transition committed successfully.
    CompactionApplied {
        /// Target conversation.
        conversation: ConversationId,
        /// Predecessor segment.
        from_segment: SegmentId,
        /// Successor segment.
        to_segment: SegmentId,
        /// Strategy that produced the applied transition.
        strategy: ContextStrategyKind,
        /// Estimated input tokens before transition.
        before_tokens: u64,
        /// Estimated input tokens after transition.
        after_tokens: u64,
    },
    /// Configured background fallback executed.
    FallbackExecuted {
        /// Target conversation.
        conversation: ConversationId,
        /// Short category label.
        fallback: &'static str,
    },
    /// Compaction attempt failed cleanly without modifying history.
    CompactionFailed {
        /// Target conversation.
        conversation: ConversationId,
        /// Short category label.
        reason: &'static str,
    },
}

/// Prompt-free snapshot of engine counters and recent diagnostic events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompactionStatus {
    /// Total preparations started.
    pub preparations_started: u64,
    /// Total candidates made ready.
    pub candidates_ready: u64,
    /// Total candidates invalidated.
    pub candidates_invalidated: u64,
    /// Total transitions committed.
    pub compactions_applied: u64,
    /// Total background fallbacks triggered.
    pub fallbacks_executed: u64,
    /// Total failed attempts.
    pub failures: u64,
    /// Currently running preparations.
    pub active_preparations: usize,
    /// Currently retained candidates.
    pub retained_candidates: usize,
    /// Currently retained candidate bytes.
    pub retained_bytes: usize,
    /// Separate cumulative usage spent on compaction inference.
    pub compaction_usage: Usage,
    /// Usage that could no longer be attributed to a specific conversation
    /// because the bounded per-conversation `unaccounted_usage` map evicted
    /// its entry (`C9-A07`). Already included in `compaction_usage`.
    pub evicted_unaccounted_usage: Usage,
    /// Live snapshot of usage currently pending drain by a subsequent loop
    /// turn on any conversation (`C9-A07`). Already included in
    /// `compaction_usage`.
    pub pending_unaccounted_usage: Usage,
    /// Last effective budget snapshot observed.
    pub last_budget: Option<ContextBudgetSnapshot>,
    /// Bounded recent event history.
    pub recent_events: Vec<CompactionEvent>,
}

/// Thread-safe bounded observability collector.
pub struct Observer {
    inner: Mutex<ObserverState>,
}

#[derive(Default)]
struct ObserverState {
    status: CompactionStatus,
    events: VecDeque<CompactionEvent>,
}

impl Default for Observer {
    fn default() -> Self {
        Self::new()
    }
}

impl Observer {
    /// Creates an empty bounded observer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ObserverState::default()),
        }
    }

    /// Records one event and updates aggregate counters without blocking I/O.
    pub fn record(&self, event: CompactionEvent) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &event {
            CompactionEvent::PreparationStarted { budget, .. } => {
                guard.status.preparations_started =
                    guard.status.preparations_started.saturating_add(1);
                guard.status.last_budget = Some(*budget);
            }
            CompactionEvent::CandidateReady { .. } => {
                guard.status.candidates_ready = guard.status.candidates_ready.saturating_add(1);
            }
            CompactionEvent::CandidateInvalidated { .. } => {
                guard.status.candidates_invalidated =
                    guard.status.candidates_invalidated.saturating_add(1);
            }
            CompactionEvent::CompactionApplied { .. } => {
                guard.status.compactions_applied =
                    guard.status.compactions_applied.saturating_add(1);
            }
            CompactionEvent::FallbackExecuted { .. } => {
                guard.status.fallbacks_executed = guard.status.fallbacks_executed.saturating_add(1);
            }
            CompactionEvent::CompactionFailed { .. } => {
                guard.status.failures = guard.status.failures.saturating_add(1);
            }
        }
        if guard.events.len() >= MAX_OBSERVATION_EVENTS {
            guard.events.pop_front();
        }
        guard.events.push_back(event);
    }

    /// Records billable compaction inference usage regardless of whether the
    /// produced summary passed validation or was later applied or discarded.
    pub fn record_usage(&self, usage: &Usage) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fold_usage(&mut guard.status.compaction_usage, usage);
    }

    /// Records usage evicted from the bounded per-conversation unaccounted map
    /// so it remains explicitly observable instead of silently dropped (`C9-A07`).
    pub fn record_evicted_unaccounted(&self, usage: &Usage) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fold_usage(&mut guard.status.evicted_unaccounted_usage, usage);
    }

    /// Returns a cloned snapshot combining counters with live runtime gauges.
    #[must_use]
    pub fn snapshot(
        &self,
        active_preparations: usize,
        retained_candidates: usize,
        retained_bytes: usize,
        pending_unaccounted_usage: Usage,
    ) -> CompactionStatus {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = guard.status.clone();
        out.active_preparations = active_preparations;
        out.retained_candidates = retained_candidates;
        out.retained_bytes = retained_bytes;
        out.pending_unaccounted_usage = pending_unaccounted_usage;
        out.recent_events = guard.events.iter().cloned().collect();
        out
    }
}

fn add_opt(acc: &mut Option<u64>, delta: Option<u64>) {
    if let Some(value) = delta {
        *acc = Some(acc.unwrap_or(0).saturating_add(value));
    }
}

pub(crate) fn fold_usage(total: &mut Usage, delta: &Usage) {
    add_opt(&mut total.input_tokens, delta.input_tokens);
    add_opt(&mut total.output_tokens, delta.output_tokens);
    add_opt(&mut total.reasoning_tokens, delta.reasoning_tokens);
    add_opt(&mut total.cache_read_tokens, delta.cache_read_tokens);
    add_opt(&mut total.cache_write_tokens, delta.cache_write_tokens);
    add_opt(&mut total.audio_input_tokens, delta.audio_input_tokens);
    add_opt(&mut total.audio_output_tokens, delta.audio_output_tokens);
    for (key, count) in &delta.extension {
        let amount = total.extension.entry(key.clone()).or_default();
        *amount = amount.saturating_add(*count);
    }
}
