//! Observation event wire variants for `north.agent-loop.execute` (`0.2.0`).

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use crate::{WireOutcome, WireReference, WireUsage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One typed observation event returned inside an observation page.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum WireEvent {
    /// The execution entered a new lifecycle phase.
    PhaseChanged {
        /// New phase name.
        phase: String,
    },
    /// A supervised inference attempt started.
    InferenceStarted {
        /// Host inference execution identity.
        execution: String,
        /// One-based attempt ordinal.
        attempt: u32,
        /// Retry ordinal.
        retry_attempt: u32,
    },
    /// Provisional text delta before assistant message commit.
    ProvisionalTextDelta {
        /// Part index in the in-flight response.
        index: u32,
        /// Text chunk.
        text: String,
    },
    /// Provisional reasoning delta before assistant message commit.
    ProvisionalReasoningDelta {
        /// Part index in the in-flight response.
        index: u32,
        /// Reasoning text chunk.
        text: String,
    },
    /// Provisional notice that the model began streaming a tool call.
    ProvisionalToolCallStarted {
        /// Native part index.
        index: u32,
        /// Native tool-call identity.
        call_id: String,
        /// Tool name emitted by the model.
        name: String,
    },
    /// A transient inference failure was scheduled for retry.
    RetryScheduled {
        /// Retry ordinal.
        retry_attempt: u32,
        /// Bounded wait in milliseconds.
        delay_ms: u64,
        /// Typed retry reason name.
        reason: String,
    },
    /// A scheduled retry attempt began.
    RetryStarted {
        /// Retry ordinal.
        retry_attempt: u32,
    },
    /// A message was atomically committed to the conversation store.
    MessageCommitted {
        /// Committed message reference.
        reference: WireReference,
        /// Application provenance name.
        provenance: String,
        /// Producing extension, when provenance is an extension.
        extension: Option<String>,
    },
    /// A committed tool call began executing.
    ToolStarted {
        /// Native tool-call identity.
        call_id: String,
        /// Tool name.
        name: String,
    },
    /// Bounded live progress emitted by a running tool.
    ToolProgress {
        /// Native tool-call identity.
        call_id: String,
        /// Bounded progress text.
        message: String,
    },
    /// A committed tool call reached its settled committed result.
    ToolSettled {
        /// Native tool-call identity.
        call_id: String,
        /// Settled classification name.
        status: String,
    },
    /// A pending steered or queued input was committed into the execution.
    PendingInputConsumed {
        /// Consumed input identity.
        input: String,
        /// Committed message reference.
        reference: WireReference,
    },
    /// A context compaction transition committed atomically.
    ContextCompacted {
        /// Predecessor segment replaced.
        from_segment: String,
        /// Newly committed successor segment.
        to_segment: String,
        /// Number of leading messages covered.
        covered_messages: usize,
        /// Compaction strategy name.
        strategy: String,
        /// Separate compaction inference usage, when reported.
        #[serde(skip_serializing_if = "Option::is_none")]
        compaction_usage: Option<WireUsage>,
    },
    /// Cumulative observed usage was updated.
    UsageUpdated {
        /// Aggregated usage so far.
        total: WireUsage,
    },
    /// The execution reached terminal state.
    Terminal {
        /// Final settled outcome.
        outcome: Box<WireOutcome>,
    },
}
