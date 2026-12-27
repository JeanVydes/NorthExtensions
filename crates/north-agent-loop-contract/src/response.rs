//! Typed wire response DTOs for `north.agent-loop.execute` (`0.2.0`).

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use crate::event::WireEvent;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Tagged wire response returned by `north.agent-loop.execute` (`0.2.0`).
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WireResponse {
    /// Terminal outcome of a run or await request.
    Outcome(WireOutcome),
    /// Admission receipt of a submit request.
    Receipt(WireReceipt),
    /// Outcome of a cancellation request.
    Cancel(WireCancel),
    /// Result of removing a pending input.
    RemovePending {
        /// Removal status name.
        status: String,
    },
    /// One bounded page of execution observations.
    Observation(WireObservationPage),
    /// Active execution of a conversation, when any.
    Active {
        /// Active execution identity.
        execution: Option<String>,
    },
}

/// Settled summary of one loop execution.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireOutcome {
    /// Loop execution identity.
    pub execution: String,
    /// Conversation identity.
    pub conversation: String,
    /// Final conversation revision.
    pub revision: u64,
    /// Reference to the last committed assistant message.
    pub last_assistant: Option<WireReference>,
    /// Typed termination name.
    pub termination: String,
    /// Number of inferences executed.
    pub inferences: u32,
    /// Number of tool calls settled.
    pub tool_calls: u32,
    /// Aggregated native token usage.
    #[serde(flatten)]
    pub usage: WireUsage,
    /// Separate compaction inference usage, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_usage: Option<WireUsage>,
    /// Per-attempt accounting records.
    pub attempts: Vec<WireAttempt>,
}

/// Accounting for one inference attempt.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireAttempt {
    /// Reference to the message committed by this attempt.
    pub committed_message: Option<WireReference>,
    /// Host inference execution identity.
    pub execution: String,
    /// One-based attempt ordinal.
    pub attempt: u32,
    /// Retry ordinal within this inference step.
    pub retry_attempt: u32,
    /// Attempt status name.
    pub status: String,
    /// Native usage reported by the provider.
    #[serde(flatten)]
    pub usage: WireUsage,
}

/// Reference to one committed conversation message.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireReference {
    /// Conversation identity.
    pub conversation: String,
    /// Segment identity.
    pub segment: String,
    /// Item identity inside the segment.
    pub item: String,
}

/// Receipt returned for an admitted input.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireReceipt {
    /// Committed message reference, when known.
    pub reference: Option<WireReference>,
    /// Known terminal termination, when reconciled.
    pub termination: Option<String>,
    /// Input identity.
    pub input_id: String,
    /// Conversation identity.
    pub conversation: String,
    /// Disposition name.
    pub disposition: String,
    /// Admitted or active execution identity.
    pub execution: Option<String>,
    /// Execution being cancelled by an interrupt, when present.
    pub cancelling: Option<String>,
    /// Retained outcome for a reconciled duplicate, when present.
    pub outcome: Option<WireOutcome>,
}

/// Outcome of an explicit cancellation request.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireCancel {
    /// Cancellation status name.
    pub status: String,
    /// Affected execution identity.
    pub execution: Option<String>,
    /// Known terminal termination, when already settled.
    pub termination: Option<String>,
}

/// One bounded page of execution observations.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireObservationPage {
    /// Known termination, when the execution is terminal.
    pub termination: Option<String>,
    /// Total usage known for the execution.
    pub total: WireUsage,
    /// Per-attempt accounting records.
    pub attempts: Vec<WireAttempt>,
    /// Observed execution identity.
    pub execution: String,
    /// Conversation identity.
    pub conversation: String,
    /// Current execution phase name.
    pub phase: String,
    /// Earliest retained observation cursor.
    pub earliest_cursor: Option<u64>,
    /// Cursor to use for the next observation page.
    pub next_cursor: Option<u64>,
    /// Whether any retained event was evicted or withheld.
    pub gap: bool,
    /// Retained observation events in cursor order.
    pub events: Vec<WireObservation>,
    /// Final outcome when terminal.
    pub outcome: Option<WireOutcome>,
}

/// One cursor-addressed observation event.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireObservation {
    /// Monotonic observation cursor.
    pub cursor: u64,
    /// Typed event payload.
    #[serde(flatten)]
    pub event: WireEvent,
}

/// Native token usage counters and provider extension counters.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct WireUsage {
    /// Input tokens.
    pub input_tokens: Option<u64>,
    /// Output tokens.
    pub output_tokens: Option<u64>,
    /// Reasoning tokens.
    pub reasoning_tokens: Option<u64>,
    /// Prompt-cache read tokens.
    pub cache_read_tokens: Option<u64>,
    /// Prompt-cache write tokens.
    pub cache_write_tokens: Option<u64>,
    /// Audio input tokens.
    pub audio_input_tokens: Option<u64>,
    /// Audio output tokens.
    pub audio_output_tokens: Option<u64>,
    /// Provider-reported extension counters.
    pub extension: std::collections::BTreeMap<String, u64>,
}
