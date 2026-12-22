//! Typed wire DTOs for the Agent Loop RAEP operation (`0.2.0`).

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use crate::{DeliveryPolicy, WakePolicy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Tagged wire command accepted by `north.agent-loop.execute` (`0.2.0`).
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum WireCommand {
    /// Submit an interactive input and await terminal settlement.
    Run {
        conversation: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        task: Option<String>,
        #[serde(default)]
        parts: Option<Vec<WireInputPart>>,
        #[serde(default)]
        delivery: Option<WireDelivery>,
        #[serde(default)]
        wake: Option<WireWake>,
        #[serde(default)]
        input_id: Option<String>,
    },
    /// Admit an interactive input and return immediately with its receipt.
    Submit {
        conversation: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        task: Option<String>,
        #[serde(default)]
        parts: Option<Vec<WireInputPart>>,
        #[serde(default)]
        delivery: Option<WireDelivery>,
        #[serde(default)]
        wake: Option<WireWake>,
        #[serde(default)]
        input_id: Option<String>,
    },
    /// Explicitly cancel a specific execution or a conversation's active run.
    Cancel {
        #[serde(default)]
        execution: Option<String>,
        #[serde(default)]
        conversation: Option<String>,
    },
    /// Remove an unconsumed pending input.
    RemovePending {
        conversation: String,
        input_id: String,
    },
    /// Read a bounded cursor-addressed page of execution observations.
    Observe {
        execution: String,
        #[serde(default)]
        after: Option<u64>,
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Query the currently active execution of a conversation.
    Active { conversation: String },
    /// Await terminal settlement of an already admitted execution.
    Await { execution: String },
}

/// One typed multimodal user message part accepted over RAEP.
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum WireInputPart {
    /// UTF-8 text segment.
    Text { text: String },
    /// Native media segment (image, audio, video, or document).
    Media {
        kind: WireMediaKind,
        mime: String,
        source: WireMediaSource,
    },
}

/// Native media family accepted on the wire.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WireMediaKind {
    Image,
    Audio,
    Video,
    Document,
}

/// Native media byte source accepted on the wire.
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "source", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum WireMediaSource {
    /// Base64-encoded inline media bytes.
    Inline { data_base64: String },
    /// Remote media URL.
    Url { url: String },
    /// Pre-stored Norte blob identifier.
    Blob { id: String },
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WireDelivery {
    Submit,
    Steer,
    Enqueue,
    Interrupt,
}

impl From<WireDelivery> for DeliveryPolicy {
    fn from(value: WireDelivery) -> Self {
        match value {
            WireDelivery::Submit => Self::Submit,
            WireDelivery::Steer => Self::Steer,
            WireDelivery::Enqueue => Self::Enqueue,
            WireDelivery::Interrupt => Self::Interrupt,
        }
    }
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WireWake {
    None,
    WakeIfIdle,
}

impl From<WireWake> for WakePolicy {
    fn from(value: WireWake) -> Self {
        match value {
            WireWake::None => Self::None,
            WireWake::WakeIfIdle => Self::WakeIfIdle,
        }
    }
}

/// Tagged wire response returned by `north.agent-loop.execute` (`0.2.0`).
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum WireResponse {
    Outcome(WireOutcome),
    Receipt(WireReceipt),
    Cancel(WireCancel),
    RemovePending { status: &'static str },
    Observation(WireObservationPage),
    Active { execution: Option<String> },
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireOutcome {
    pub(super) execution: String,
    pub(super) conversation: String,
    pub(super) revision: u64,
    pub(super) last_assistant: Option<WireReference>,
    pub(super) termination: &'static str,
    pub(super) inferences: u32,
    pub(super) tool_calls: u32,
    pub(super) input_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
    pub(super) attempts: Vec<WireAttempt>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireAttempt {
    pub(super) execution: String,
    pub(super) attempt: u32,
    pub(super) retry_attempt: u32,
    pub(super) status: &'static str,
    pub(super) input_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireReference {
    pub(super) conversation: String,
    pub(super) segment: String,
    pub(super) item: String,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireReceipt {
    pub(super) input_id: String,
    pub(super) conversation: String,
    pub(super) disposition: &'static str,
    pub(super) execution: Option<String>,
    pub(super) cancelling: Option<String>,
    pub(super) outcome: Option<WireOutcome>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireCancel {
    pub(super) status: &'static str,
    pub(super) execution: Option<String>,
    pub(super) termination: Option<&'static str>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireObservationPage {
    pub(super) execution: String,
    pub(super) conversation: String,
    pub(super) phase: &'static str,
    pub(super) earliest_cursor: Option<u64>,
    pub(super) next_cursor: Option<u64>,
    pub(super) gap: bool,
    pub(super) events: Vec<WireObservation>,
    pub(super) outcome: Option<WireOutcome>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WireObservation {
    pub(super) cursor: u64,
    pub(super) event: &'static str,
    pub(super) detail: Option<String>,
}
