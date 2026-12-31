//! Cursor-based live and post-mortem execution observation.
//!
//! Observation distinguishes provisional streaming output from committed
//! conversation messages, enforces bounded memory with explicit gap reporting,
//! and never exposes opaque provider continuity bytes or raw reasoning
//! signatures.

use crate::identity::{InputId, LoopExecutionId, ObservationCursor};
use crate::outcome::{ExecutionPhase, RunOutcome};
use norte_core::{CallId, ToolName, Usage};
use north_conversations::{ConversationId, MessageProvenance, MessageRef};
use north_inference_api::ExecutionId;

/// Typed category explaining why a transient provider failure was scheduled
/// for retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RetryReason {
    /// Provider rate limit (`RateLimited`).
    RateLimited,
    /// Provider model capacity overload (`ModelOverloaded`).
    ModelOverloaded,
    /// Transient provider server error (`ServerError`).
    ServerError,
    /// Transient transport failure (`Transport`).
    Transport,
}

/// Settled classification of one committed tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ToolSettlementKind {
    /// Tool executed normally and its authorized result was committed.
    Completed,
    /// Tool returned an error or was unavailable and its error result was
    /// committed.
    Failed,
    /// Tool execution was cancelled or interrupted; settled honestly without
    /// disclosing unverified late output.
    Cancelled,
    /// Tool disclosure was denied due to authorization revocation; settled
    /// without leaking output bytes.
    DisclosureDenied,
    /// Tool was committed in a batch but never started due to cancellation,
    /// deadline, or budget exhaustion.
    NotExecuted,
}

/// Output stream carrying a bounded tool progress chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolStreamKind {
    /// Standard output stream.
    Stdout,
    /// Standard error stream.
    Stderr,
}

/// Accuracy classification of a reported context budget update.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BudgetConfidence {
    /// Directly backed by provider token usage for the current envelope.
    Exact,
    /// Estimated from encoded message size without matching provider usage.
    Estimated,
    /// Context limit is unavailable from binding capabilities.
    Unavailable,
}

/// One typed event in an execution's bounded observation stream.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObservationEvent {
    /// The execution entered a new lifecycle phase.
    PhaseChanged {
        /// New lifecycle phase.
        phase: ExecutionPhase,
    },
    /// A supervised inference attempt was admitted by North.
    InferenceStarted {
        /// Host inference execution identity.
        execution: ExecutionId,
        /// One-based attempt ordinal within this loop execution.
        attempt: u32,
        /// Zero for the first try, or the retry ordinal.
        retry_attempt: u32,
    },
    /// Provisional text delta streamed before assistant message commit.
    ProvisionalTextDelta {
        /// Part index within the in-flight response.
        index: u32,
        /// Text chunk.
        text: String,
    },
    /// Provisional human-readable reasoning summary delta (never opaque
    /// continuity or signature bytes).
    ProvisionalReasoningDelta {
        /// Part index within the in-flight response.
        index: u32,
        /// Reasoning text chunk.
        text: String,
    },
    /// Provisional notice that the model began streaming a tool call.
    ProvisionalToolCallStarted {
        /// Native index of the streamed tool-call part.
        index: u32,
        /// Native tool-call identity.
        call_id: CallId,
        /// Tool name emitted by the model.
        name: ToolName,
    },
    /// A transient inference failure was scheduled for retry.
    RetryScheduled {
        /// Retry ordinal (1-based).
        retry_attempt: u32,
        /// Scheduled bounded wait in milliseconds.
        delay_ms: u64,
        /// Typed transient failure reason.
        reason: RetryReason,
    },
    /// A scheduled retry attempt began.
    RetryStarted {
        /// Retry ordinal (1-based).
        retry_attempt: u32,
    },
    /// A message was atomically committed to the conversation store.
    MessageCommitted {
        /// Committed conversation message reference.
        reference: MessageRef,
        /// Committed application provenance.
        provenance: MessageProvenance,
    },
    /// A committed tool call began executing.
    ToolStarted {
        /// Native tool-call identity.
        call_id: CallId,
        /// Tool name.
        name: ToolName,
    },
    /// Bounded live progress emitted by a running tool via `ProgressSink`.
    ToolProgress {
        /// Native tool-call identity.
        call_id: CallId,
        /// Output stream producing this chunk.
        stream: ToolStreamKind,
        /// Bounded progress text.
        message: String,
    },
    /// A committed tool call reached its settled committed result.
    ToolSettled {
        /// Native tool-call identity.
        call_id: CallId,
        /// Settled classification.
        status: ToolSettlementKind,
        /// Observed wall-clock duration in milliseconds.
        duration_ms: u64,
    },
    /// A pending steered/queued input was atomically committed into the
    /// execution.
    PendingInputConsumed {
        /// Consumed input identity.
        input: InputId,
        /// Committed message reference.
        reference: MessageRef,
    },
    /// A context compaction transition committed atomically.
    ContextCompacted {
        /// Predecessor segment replaced.
        from_segment: north_conversations::SegmentId,
        /// Newly committed successor segment.
        to_segment: north_conversations::SegmentId,
        /// Number of leading messages covered.
        covered_messages: usize,
        /// Strategy that produced the transition.
        strategy: crate::ContextStrategyKind,
        /// Separate compaction inference usage when reported.
        compaction_usage: Option<Usage>,
    },
    /// Context budget estimate updated on resolution, usage, or compaction.
    ContextBudgetUpdated {
        /// Observed or estimated tokens used.
        used_tokens: Option<u64>,
        /// Maximum context window tokens declared by the binding.
        limit_tokens: Option<u64>,
        /// Remaining context window tokens, when both used and limit are known.
        remaining_tokens: Option<u64>,
        /// Percentage of context window used, when computable.
        percent_used: Option<u16>,
        /// Confidence classification.
        confidence: BudgetConfidence,
        /// Update source (`resolution`, `usage`, `compaction`).
        source: &'static str,
    },
    /// Cumulative observed usage across attempts updated.
    UsageUpdated {
        /// Aggregated observed usage so far.
        total: Usage,
    },
    /// Execution reached terminal state after all required settlement and
    /// persistence succeeded.
    Terminal {
        /// Final settled execution outcome.
        outcome: Box<RunOutcome>,
    },
}

/// One cursor-addressed observation record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservationRecord {
    /// Monotonic cursor of this record.
    pub cursor: ObservationCursor,
    /// Typed observation payload.
    pub event: ObservationEvent,
}

/// Request to read a bounded page of observations for one execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserveRequest {
    /// Target execution identifier.
    pub execution: LoopExecutionId,
    /// Exclusive lower cursor bound; `None` starts from the oldest retained
    /// record.
    pub after: Option<ObservationCursor>,
    /// Maximum number of events to return in this page (capped by loop limits).
    pub limit: usize,
}

/// One bounded observation page with explicit gap indication and terminal
/// outcome when available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservationPage {
    /// Attempt accounting retained independently of event eviction.
    pub usage: crate::outcome::ExecutionUsage,
    /// Terminal status including executions settled with an error.
    pub termination: Option<crate::outcome::RunTermination>,
    /// Observed execution identifier.
    pub execution: LoopExecutionId,
    /// Target conversation.
    pub conversation: ConversationId,
    /// Current lifecycle phase at the moment of snapshot.
    pub phase: ExecutionPhase,
    /// Oldest cursor still retained in the bounded ring buffer.
    pub earliest_cursor: Option<ObservationCursor>,
    /// Next cursor to pass as `after` on subsequent polls.
    pub next_cursor: Option<ObservationCursor>,
    /// `true` when records after the requested cursor (or live stream events)
    /// were evicted before the observer read them.
    pub gap: bool,
    /// Bounded events in monotonic cursor order.
    pub events: Vec<ObservationRecord>,
    /// Final settled outcome once `phase == ExecutionPhase::Terminal`.
    pub outcome: Option<RunOutcome>,
}
