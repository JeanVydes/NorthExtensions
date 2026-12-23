//! Execution lifecycle states, usage accounting, and settled outcomes.

use crate::identity::LoopExecutionId;
use norte_core::Usage;
use north_conversations::{ContentRevision, ConversationId, MessageRef};
use north_inference_api::ExecutionId;

/// Counts of dropped correlated tool notifications separated by boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotificationDropStats {
    /// Notifications dropped by the Agent Loop consumer after permanent
    /// rejection, unknown/evicted correlation, or exhausted retries.
    pub consumer: u64,
    /// Notifications dropped by registered `ToolNotificationSource` providers
    /// before reaching the Agent Loop.
    pub provider: u64,
}

/// Explicit lifecycle phase of one admitted Agent Loop execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExecutionPhase {
    /// Queued awaiting dispatch or conversation availability.
    Pending,
    /// Admitted and holding execution ownership.
    Admitted,
    /// Loading committed conversation history.
    Loading,
    /// Reconciling interrupted historical tool calls.
    Recovering,
    /// Preparing the next inference request or committing pending inputs.
    Preparing,
    /// Driving a supervised streaming inference attempt.
    Inferring,
    /// Executing committed native tool calls.
    ExecutingTools,
    /// Waiting to retry a transient provider failure.
    RetryWaiting,
    /// Settling outstanding tool calls and final persistence before exit.
    Settling,
    /// All physical work and required settlement have completed.
    Terminal,
}

/// Terminal status of one supervised inference attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AttemptStatus {
    /// Inference completed normally with a materialized assistant message.
    Completed,
    /// Inference failed (transient or terminal provider/stream failure).
    Failed,
    /// Inference was cancelled before completion.
    Cancelled,
}

/// Correlated record of one supervised inference attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InferenceAttemptRecord {
    /// Host execution identity returned by `InferenceService`.
    pub execution: ExecutionId,
    /// One-based inference attempt ordinal within the loop execution.
    pub attempt: u32,
    /// Retry index when this attempt retried a prior transient failure.
    pub retry_attempt: u32,
    /// Settled attempt status.
    pub status: AttemptStatus,
    /// Native usage observed during this attempt (retained on failure/cancel).
    pub usage: Usage,
    /// Committed assistant message reference, when one was committed.
    pub committed_message: Option<MessageRef>,
    /// Prompt-free SHA-256 digest of the stable prefix envelope for this attempt.
    pub prefix_digest: Option<norte_core::Digest>,
}

/// Aggregated usage and attempt correlation for one loop execution.
///
/// Each inference attempt contributes its final (or recovered partial) usage
/// snapshot once; repeated cumulative events within one stream are never
/// double-counted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionUsage {
    /// Sum of observed token counts across all attempts (completed, failed,
    /// cancelled, and compaction inference).
    pub total: Usage,
    /// Separate sum of observed token counts spent on compaction inference
    /// (also included in `total`).
    pub compaction_total: Usage,
    /// Per-attempt correlation records in execution order.
    pub attempts: Vec<InferenceAttemptRecord>,
}

impl ExecutionUsage {
    /// Records one completed, failed, or cancelled inference attempt and folds
    /// its observed usage into `total` without double-counting.
    pub fn record(&mut self, record: InferenceAttemptRecord) {
        add_usage(&mut self.total, &record.usage);
        self.attempts.push(record);
    }

    /// Records usage consumed by context compaction both separately in
    /// `compaction_total` and inside `total`.
    pub fn record_compaction(&mut self, usage: &Usage) {
        add_usage(&mut self.compaction_total, usage);
        add_usage(&mut self.total, usage);
    }
}

fn add_opt(acc: &mut Option<u64>, delta: Option<u64>) {
    if let Some(value) = delta {
        *acc = Some(acc.unwrap_or(0).saturating_add(value));
    }
}

fn add_usage(total: &mut Usage, delta: &Usage) {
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

/// Where the execution committed its result, its correlated usage, and why it
/// terminated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutcome {
    /// Stable identity of this Agent Loop execution.
    pub execution: LoopExecutionId,
    /// Conversation the run mutated.
    pub conversation: ConversationId,
    /// Content revision after the last committed mutation.
    pub revision: ContentRevision,
    /// The last committed assistant message, when one exists.
    pub last_assistant: Option<MessageRef>,
    /// Why the run terminated.
    pub termination: RunTermination,
    /// Supervised inferences completed.
    pub inferences: u32,
    /// Tool calls executed or explicitly settled.
    pub tool_calls: u32,
    /// Correlated inference attempts and observed usage across the execution.
    pub usage: ExecutionUsage,
}

/// Known settled reason for an execution that committed sufficient state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RunTermination {
    /// The assistant finished normally without pending tool calls.
    Completed,
    /// The model hit its output limit.
    OutputLimit,
    /// The model refused.
    Refused,
    /// The provider's content filter stopped the model.
    ContentFiltered,
    /// The configured inference budget was exhausted.
    InferenceLimit,
    /// The configured tool-call budget was exhausted.
    ToolCallLimit,
    /// The configured aggregate conversation history limit was reached.
    HistoryLimit,
    /// The absolute run deadline elapsed.
    DeadlineExceeded,
    /// The caller, an interrupt, or shutdown cancelled the execution.
    Cancelled,
    /// An effect or commit was interrupted without a trustworthy outcome.
    Interrupted,
    /// Inference or execution failed cleanly after settling committed state.
    Failed,
}
