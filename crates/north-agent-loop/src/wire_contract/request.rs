//! Typed wire request DTOs for `north.agent-loop.execute` (`0.3.0`).

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Optional per-request model override preserving separate provider and model identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WireModelOverride {
    /// Select an authorized installation binding alias.
    Binding {
        /// Binding alias configured in the host catalog.
        binding: String,
    },
    /// Select an authorized native provider and model pair (kept independent).
    Model {
        /// Native provider identity (may contain slashes).
        provider: String,
        /// Native model identity (may contain slashes).
        model: String,
    },
}

/// Optional per-request reasoning override validated against effective binding capabilities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WireReasoningOverride {
    /// Defer to the model's automatic reasoning behavior.
    Auto,
    /// Disable reasoning explicitly (rejected when `can_disable == false`).
    Off,
    /// Request a specific named reasoning effort (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`).
    Effort {
        /// Effort level string.
        effort: String,
    },
    /// Request an explicit reasoning token budget.
    Budget {
        /// Maximum reasoning tokens.
        tokens: u32,
    },
}

/// Tagged wire command accepted by `north.agent-loop.execute` (`0.3.0`).
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WireCommand {
    /// Submit an interactive input and await terminal settlement.
    Run {
        /// Target conversation identifier.
        conversation: String,
        /// Optional native agent identifier.
        agent: Option<String>,
        /// Optional model override for this execution.
        #[serde(default)]
        model: Option<WireModelOverride>,
        /// Optional reasoning override for this execution.
        #[serde(default)]
        reasoning: Option<WireReasoningOverride>,
        /// Optional text task.
        #[serde(default)]
        task: Option<String>,
        /// Optional typed multimodal parts.
        #[serde(default)]
        parts: Option<Vec<WireInputPart>>,
        /// Delivery policy for an active conversation.
        #[serde(default)]
        delivery: Option<WireDelivery>,
        /// Wake policy for an idle conversation.
        #[serde(default)]
        wake: Option<WireWake>,
        /// Optional caller-owned stable input identity.
        #[serde(default)]
        input_id: Option<String>,
    },
    /// Admit an interactive input and return immediately with its receipt.
    Submit {
        /// Target conversation identifier.
        conversation: String,
        /// Optional native agent identifier.
        agent: Option<String>,
        /// Optional model override for this execution.
        #[serde(default)]
        model: Option<WireModelOverride>,
        /// Optional reasoning override for this execution.
        #[serde(default)]
        reasoning: Option<WireReasoningOverride>,
        /// Optional text task.
        #[serde(default)]
        task: Option<String>,
        /// Optional typed multimodal parts.
        #[serde(default)]
        parts: Option<Vec<WireInputPart>>,
        /// Delivery policy for an active conversation.
        #[serde(default)]
        delivery: Option<WireDelivery>,
        /// Wake policy for an idle conversation.
        #[serde(default)]
        wake: Option<WireWake>,
        /// Optional caller-owned stable input identity.
        #[serde(default)]
        input_id: Option<String>,
    },
    /// Explicitly cancel a specific execution or a conversation's active run.
    Cancel {
        /// Exact execution to cancel.
        #[serde(default)]
        execution: Option<String>,
        /// Conversation whose active execution is cancelled.
        #[serde(default)]
        conversation: Option<String>,
    },
    /// Remove an unconsumed pending input.
    RemovePending {
        /// Target conversation identifier.
        conversation: String,
        /// Pending input identity to remove.
        input_id: String,
    },
    /// Read a bounded cursor-addressed page of execution observations.
    Observe {
        /// Execution identifier to observe.
        execution: String,
        /// Resume strictly after this observation cursor.
        #[serde(default)]
        after: Option<u64>,
        /// Maximum events in the page.
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Query the currently active execution of a conversation.
    Active {
        /// Target conversation identifier.
        conversation: String,
    },
    /// Await terminal settlement of an already admitted execution.
    Await {
        /// Execution identifier to await.
        execution: String,
    },
}

/// One typed multimodal user message part accepted over RAEP.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WireInputPart {
    /// UTF-8 text segment.
    Text {
        /// Text segment.
        text: String,
    },
    /// Native media segment (image, audio, video, or document).
    Media {
        /// Native media family.
        kind: WireMediaKind,
        /// Media MIME type.
        mime: String,
        /// Inline, URL or blob media source.
        source: WireMediaSource,
    },
}

/// Native media family accepted on the wire.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WireMediaKind {
    /// Image media.
    Image,
    /// Audio media.
    Audio,
    /// Video media.
    Video,
    /// Document media.
    Document,
}

/// Native media byte source accepted on the wire.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "source", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WireMediaSource {
    /// Base64-encoded inline media bytes.
    Inline {
        /// Base64-encoded bytes.
        data_base64: String,
    },
    /// Remote media URL.
    Url {
        /// Remote media URL.
        url: String,
    },
    /// Pre-stored Norte blob identifier.
    Blob {
        /// Stored blob identifier.
        id: String,
    },
}

/// Delivery policy of an input submitted to a conversation.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WireDelivery {
    /// Deliver only when the conversation is idle; reject when active.
    Submit,
    /// Steer the active execution at its next valid boundary.
    Steer,
    /// Queue for the next turn boundary.
    Enqueue,
    /// Cancel the active execution and run this input as its replacement.
    Interrupt,
}

/// Wake policy for an idle conversation.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WireWake {
    /// Do not wake an idle conversation.
    None,
    /// Wake the conversation when idle.
    WakeIfIdle,
}
