//! Read-only wire contract for `north.agent-loop.catalog` (`0.1.0`).
//!
//! Exposes effective agents, explicit default agent (never fabricated from
//! list order), active session agent policy, authorized model bindings with
//! separate provider/model identities, multimodal/reasoning capabilities, and
//! discovered tool descriptors — zero credentials or secrets.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Exact public operation name of the Agent Loop read-only catalog contract.
pub const CATALOG_NAME: &str = "north.agent-loop.catalog";
/// Exact public version of the Agent Loop read-only catalog contract.
pub const CATALOG_VERSION: &str = "0.1.0";

/// Empty request payload for `north.agent-loop.catalog` (`0.1.0`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WireCatalogRequest {}

/// Active session's persisted agent-selection policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WireSessionPolicy {
    /// Fixed to a single concrete agent identity.
    Fixed {
        /// Authorized agent identity.
        agent: String,
    },
    /// Interactive workspace restricted to an explicit allow-list.
    WorkspaceAllowList {
        /// Permitted agent identities.
        agents: BTreeSet<String>,
    },
    /// Interactive workspace allowing any principal-authorized agent.
    WorkspaceAllAuthorized,
    /// No agent policy attached to this session (e.g. `Service` session).
    None,
}

/// Public summary of one configured agent definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireAgentInfo {
    /// Stable agent identity.
    pub id: String,
    /// Human-readable agent name.
    pub name: String,
    /// Optional agent description.
    pub description: Option<String>,
    /// Optional configured binding alias override (when selected by alias).
    pub default_binding: Option<String>,
    /// Optional configured provider identity (kept independent from model).
    pub default_provider: Option<String>,
    /// Optional configured model identity (kept independent from provider).
    pub default_model: Option<String>,
    /// Optional configured reasoning default (`auto`, `off`, `effort:<lvl>`, `budget:<n>`).
    pub default_reasoning: Option<String>,
}

/// Public input modality constraint declared by an authorized binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireModalityLimit {
    /// Modality name (`text`, `image`, `document`, `audio`, `video`).
    pub modality: String,
    /// Accepted MIME types.
    pub mime_types: Vec<String>,
    /// Optional maximum single-part size in bytes.
    pub max_bytes: Option<u64>,
    /// Optional maximum part count per request.
    pub max_count: Option<u32>,
}

/// Effective reasoning capabilities declared by an authorized binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireReasoningCaps {
    /// Whether reasoning is supported at all.
    pub supported: bool,
    /// Whether reasoning can be explicitly disabled.
    pub can_disable: bool,
    /// Supported named effort levels (`low`, `medium`, `high`, ...).
    pub efforts: Vec<String>,
    /// Default effort level, when declared.
    pub default_effort: Option<String>,
    /// Whether an explicit token budget is supported.
    pub supports_budget: bool,
    /// Maximum supported reasoning token budget, when declared.
    pub max_budget: Option<u32>,
}

/// Public descriptor of one authorized model binding (zero secrets).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireBindingInfo {
    /// Local installation binding alias.
    pub alias: String,
    /// Native provider identity (kept separate from `model`).
    pub provider: String,
    /// Native model identity (kept separate from `provider`).
    pub model: String,
    /// Whether this binding is the explicitly configured default.
    pub is_default: bool,
    /// Maximum context window in tokens, when declared.
    pub max_context: Option<u64>,
    /// Maximum input tokens, when declared.
    pub max_input: Option<u64>,
    /// Maximum output tokens, when declared.
    pub max_output: Option<u64>,
    /// Minimum output tokens, when declared.
    pub min_output: Option<u64>,
    /// Accepted input modalities and limits.
    pub input_modalities: Vec<WireModalityLimit>,
    /// Effective reasoning capabilities.
    pub reasoning: WireReasoningCaps,
}

/// Public descriptor of one discovered tool in the snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireToolInfo {
    /// Tool name exposed to models.
    pub name: String,
    /// Owning extension identifier.
    pub extension: String,
    /// Brief tool description.
    pub description: String,
}

/// Full read-only catalog response returned by `north.agent-loop.catalog` (`0.1.0`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireCatalogResponse {
    /// Active session's persisted agent-selection policy.
    pub session_policy: WireSessionPolicy,
    /// Explicitly configured default agent ID, if any (never first-in-list).
    pub default_agent: Option<String>,
    /// Explicitly configured default binding alias, if any.
    pub default_binding: Option<String>,
    /// Discovered agent definitions.
    pub agents: Vec<WireAgentInfo>,
    /// Authorized model bindings (credential-free).
    pub bindings: Vec<WireBindingInfo>,
    /// Discovered tool descriptors.
    pub tools: Vec<WireToolInfo>,
}

/// Draft 2020-12 JSON Schema of the catalog operation input.
#[must_use]
pub fn catalog_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<WireCatalogRequest>()
}

/// Draft 2020-12 JSON Schema of the serialized catalog operation output.
#[must_use]
pub fn catalog_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<WireCatalogResponse>()
}
