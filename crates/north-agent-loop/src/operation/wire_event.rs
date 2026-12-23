//! Observation event wire variants for `north.agent-loop.execute` (`0.2.0`).

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use super::wire::{WireOutcome, WireReference, WireUsage};
use schemars::JsonSchema;
use serde::Serialize;

#[derive(Serialize, JsonSchema)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub(super) enum WireEvent {
    PhaseChanged {
        phase: &'static str,
    },
    InferenceStarted {
        execution: String,
        attempt: u32,
        retry_attempt: u32,
    },
    ProvisionalTextDelta {
        index: u32,
        text: String,
    },
    ProvisionalReasoningDelta {
        index: u32,
        text: String,
    },
    ProvisionalToolCallStarted {
        index: u32,
        call_id: String,
        name: String,
    },
    RetryScheduled {
        retry_attempt: u32,
        delay_ms: u64,
        reason: &'static str,
    },
    RetryStarted {
        retry_attempt: u32,
    },
    MessageCommitted {
        reference: WireReference,
        provenance: &'static str,
        extension: Option<String>,
    },
    ToolStarted {
        call_id: String,
        name: String,
    },
    ToolProgress {
        call_id: String,
        message: String,
    },
    ToolSettled {
        call_id: String,
        status: &'static str,
    },
    PendingInputConsumed {
        input: String,
        reference: WireReference,
    },
    ContextCompacted {
        from_segment: String,
        to_segment: String,
        covered_messages: usize,
        strategy: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        compaction_usage: Option<WireUsage>,
    },
    UsageUpdated {
        total: WireUsage,
    },
    Terminal {
        outcome: Box<WireOutcome>,
    },
}

pub(super) fn project_compacted(
    from_segment: north_conversations::SegmentId,
    to_segment: north_conversations::SegmentId,
    covered_messages: usize,
    strategy: crate::ContextStrategyKind,
    compaction_usage: Option<&norte_core::Usage>,
) -> WireEvent {
    WireEvent::ContextCompacted {
        from_segment: from_segment.to_string(),
        to_segment: to_segment.to_string(),
        covered_messages,
        strategy: match strategy {
            crate::ContextStrategyKind::Boundary => "boundary",
            crate::ContextStrategyKind::Background => "background",
            crate::ContextStrategyKind::Manual => "manual",
        },
        compaction_usage: compaction_usage.map(|u| WireUsage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            reasoning_tokens: u.reasoning_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            audio_input_tokens: u.audio_input_tokens,
            audio_output_tokens: u.audio_output_tokens,
            extension: u.extension.clone(),
        }),
    }
}
