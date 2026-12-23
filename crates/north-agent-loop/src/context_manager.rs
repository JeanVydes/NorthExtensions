//! Neutral, replaceable context-management contract consumed optionally by
//! `north-agent-loop`.
//!
//! Keeping this contract inside `north-agent-loop` (outside the `native`
//! feature) mirrors `north-tools::ToolNotificationContract`: `north-compaction`
//! or any third-party extension can depend on `north-agent-loop` with
//! `default-features = false` without introducing circular dependencies in
//! Cargo or the North extension graph.
//!
//! The loop never hands out its `ConversationWriter`. Instead, it supplies an
//! immutable boundary snapshot and atomically validates and commits any
//! returned [`ContextTransition`] under the writer it already owns.

use norte_core::{Message, Usage};
use north_conversations::{
    ContentRevision, ConversationId, ItemId, MessageEvidence, MessageProvenance, NewMessage,
    OperationId, SegmentId,
};
use north_extension_api::ServiceContract;
use north_inference_api::BindingDescriptor;
use tokio_util::sync::CancellationToken;

/// Optional context-management service resolved by `north-agent-loop`.
#[derive(Clone, Copy, Debug)]
pub struct ContextManagerContract;

impl ServiceContract for ContextManagerContract {
    const ID: &'static str = "north.agent-loop.context-manager";
    const VERSION: &'static str = "0.1.0";
    type Service = dyn ContextManager;
}

/// Strategy that produced a context transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ContextStrategyKind {
    /// Synchronous compaction performed at a safe turn boundary.
    Boundary,
    /// Prepared asynchronously while ordinary turns continued, then applied.
    Background,
    /// Explicitly requested via a public manual compaction operation.
    Manual,
}

/// Provenance of the input token figure used in a budget evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BudgetMeasurement {
    /// Derived from authoritative provider-reported `Usage` of a prior turn.
    Observed,
    /// Computed by an exact provider token counter.
    Exact,
    /// Conservative non-exact estimate (never misrepresented as exact).
    ConservativeEstimate,
    /// Effective model context capacity is unknown.
    UnknownCapacity,
}

/// Typed, prompt-free summary of one context budget evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBudgetSnapshot {
    /// Total model context window when known.
    pub context_window: Option<u64>,
    /// Reserved generation output tokens.
    pub reserved_output: u64,
    /// Reserved reasoning tokens when explicitly accounted for.
    pub reserved_reasoning: u64,
    /// Effective input token budget after subtracting reservations.
    pub effective_input_budget: Option<u64>,
    /// Current measured or conservatively estimated input tokens.
    pub current_input_tokens: u64,
    /// Basis of `current_input_tokens`.
    pub measurement: BudgetMeasurement,
    /// Utilization in basis points (`0..=10_000`) when `effective_input_budget` is known.
    pub utilization_bps: Option<u32>,
    /// Estimated post-transition input tokens when reporting an applied transition.
    pub post_transition_input_tokens: Option<u64>,
}

/// Immutable safe-boundary snapshot supplied by the Agent Loop to a
/// [`ContextManager`].
#[derive(Clone, Debug)]
pub struct ContextPrepareRequest {
    /// Target conversation identifier.
    pub conversation: ConversationId,
    /// Active segment identifier observed at this boundary.
    pub segment_id: SegmentId,
    /// Active content revision observed at this boundary.
    pub content_revision: ContentRevision,
    /// Selected model binding and its declared capabilities.
    pub binding: BindingDescriptor,
    /// Serialized bytes of system and agent instructions prepended at inference.
    pub instructions_bytes: usize,
    /// Serialized bytes of active tool declarations/schemas.
    pub tools_bytes: usize,
    /// Ordered active messages on `segment_id`.
    pub messages: Vec<Message>,
    /// Stable `ItemId` aligned index-for-index with `messages`.
    pub item_ids: Vec<ItemId>,
    /// Committed `MessageEvidence` aligned index-for-index with `messages`.
    pub evidence: Vec<MessageEvidence>,
    /// Committed `MessageProvenance` aligned index-for-index with `messages`.
    pub provenances: Vec<MessageProvenance>,
    /// Most recent observed provider usage for this execution/binding, if any.
    pub last_usage: Option<Usage>,
    /// Number of leading messages in `messages` already covered by `last_usage`.
    /// Any messages after this index were appended after that inference and
    /// must be added on top of observed usage.
    pub last_usage_message_count: Option<usize>,
    /// Requested generation output token reserve, when explicitly configured.
    pub output_reserve: Option<u64>,
    /// Requested reasoning token reserve, when explicitly known.
    pub reasoning_reserve: Option<u64>,
    /// Remaining record headroom before `publish_transition` requires 2 records.
    pub available_segment_records: Option<usize>,
    /// Total continuity token objects currently present across `messages`
    /// (including nested `ToolResult` parts).
    pub continuity_token_count: usize,
    /// Host-enforced maximum continuity token objects per inference request.
    pub max_continuity_tokens: usize,
    /// Host-enforced maximum raw payload bytes per continuity token.
    pub max_continuity_token_bytes: usize,
    /// Execution cancellation token. Managers must never cancel the caller run
    /// when aborting a background preparation.
    pub cancellation: CancellationToken,
    /// `true` when the caller explicitly requested immediate manual compaction.
    pub force: bool,
}

/// Validated segment transition returned by a [`ContextManager`] for atomic
/// commit under the Agent Loop's held `ConversationWriter`.
///
/// Invariants enforced by `north-agent-loop` before committing:
/// - `expected` matches the active `ContentRevision`.
/// - `0 < covered_prefix_len <= active_len`.
/// - Covered prefix messages contain no open/unpaired `ToolCall`s.
/// - Replacement messages carry non-`User` provenance, no `ContinuityToken`
///   parts, no `ContinuityProof`, and no `ToolCall`/`ToolResult` parts.
/// - Surviving suffix messages `[covered_prefix_len..]` are preserved verbatim
///   in exact order with original `ItemId`, provenance, and tool disclosures,
///   while prior continuity proofs are invalidated because preceding history
///   changed.
#[derive(Clone, Debug)]
pub struct ContextTransition {
    /// Idempotent operation identity for `TransitionConversation`.
    pub operation_id: OperationId,
    /// Expected active content revision observed when preparing.
    pub expected: ContentRevision,
    /// Fresh successor segment identity.
    pub successor: SegmentId,
    /// Number of leading messages replaced by `replacement`.
    pub covered_prefix_len: usize,
    /// Replacement messages (derived summary and any verbatim policy messages)
    /// placed ahead of the preserved suffix.
    pub replacement: Vec<NewMessage>,
    /// Observed usage consumed by compaction inference itself, accounted both
    /// separately and inside total execution usage.
    pub compaction_usage: Option<Usage>,
    /// Strategy that produced this transition.
    pub strategy: ContextStrategyKind,
    /// Prompt-free budget evaluation snapshot for observability.
    pub budget: ContextBudgetSnapshot,
}

/// Typed failure categories returned by a [`ContextManager`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ContextManagerError {
    /// Compaction model or dependency is temporarily unavailable.
    #[error("context manager unavailable: {0}")]
    Unavailable(String),
    /// Context cannot safely fit within the effective model budget.
    #[error("context budget exhausted: {0}")]
    BudgetExceeded(String),
    /// Prepared candidate no longer matches canonical history or config.
    #[error("compaction candidate is stale")]
    CandidateStale,
    /// Compaction preparation was cancelled.
    #[error("compaction preparation cancelled")]
    Cancelled,
    /// Compaction preparation exceeded its bounded deadline.
    #[error("compaction preparation timed out")]
    TimedOut,
    /// Compaction output did not sufficiently reduce context size.
    #[error("compaction produced insufficient reduction")]
    InsufficientReduction,
    /// Compaction output was empty or violated semantic invariants.
    #[error("invalid compaction result: {0}")]
    InvalidResult(String),
    /// Caller lacks authority for the requested compaction operation.
    #[error("compaction authority denied")]
    AuthorityDenied,
    /// Concurrent compaction or transition conflicted.
    #[error("compaction conflict")]
    Conflict,
    /// Underlying conversation storage failed.
    #[error("compaction storage failure: {0}")]
    Storage(String),
    /// Unexpected internal failure.
    #[error("compaction internal failure: {0}")]
    Internal(String),
}

/// Replaceable context-management hook invoked by `north-agent-loop` at safe
/// turn boundaries (zero open tool calls).
#[async_trait::async_trait]
pub trait ContextManager: Send + Sync {
    /// Evaluates the current boundary snapshot and optionally returns a
    /// validated [`ContextTransition`] to commit atomically.
    ///
    /// Returning `Ok(None)` leaves active history untouched (for example,
    /// below threshold or while a background preparation is still running).
    ///
    /// # Errors
    /// Returns a typed [`ContextManagerError`] when compaction fails or the
    /// context cannot safely continue under the configured policy.
    async fn prepare(
        &self,
        request: ContextPrepareRequest,
    ) -> Result<Option<ContextTransition>, ContextManagerError>;

    /// Notifies the manager that `operation_id` committed `successor`.
    async fn notify_applied(
        &self,
        _conversation: ConversationId,
        _operation_id: OperationId,
        _successor: SegmentId,
    ) {
    }

    /// Notifies the manager that a returned transition was rejected before or
    /// during commit.
    async fn notify_rejected(
        &self,
        _conversation: ConversationId,
        _operation_id: OperationId,
        _reason: ContextManagerError,
    ) {
    }

    /// Drains any compaction inference usage incurred for `conversation` that
    /// was NOT already reported via an applied [`ContextTransition`] (for
    /// example discarded, overwritten, stale, evicted, or failed background
    /// preparations).
    fn take_unaccounted_usage(&self, _conversation: ConversationId) -> Option<Usage> {
        None
    }
}
