//! Public wire contract for the North conversation operations.
//!
//! Owns only the stable request/response DTOs and exact contract identities
//! for `north.conversations.create`, `north.conversations.list` and
//! `north.conversations.read`. It links no store, extension host or runtime
//! implementation, so client adapters can consume it independently.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schemas for typed boundary DTOs"
)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Exact public operation name of conversation creation.
pub const CREATE_NAME: &str = "north.conversations.create";
/// Exact public version of conversation creation.
pub const CREATE_VERSION: &str = "0.1.0";
/// Exact public operation name of conversation listing.
pub const LIST_NAME: &str = "north.conversations.list";
/// Exact public version of conversation listing.
pub const LIST_VERSION: &str = "0.1.0";
/// Exact public operation name of conversation reads.
pub const READ_NAME: &str = "north.conversations.read";
/// Exact public version of conversation reads.
pub const READ_VERSION: &str = "0.1.0";
/// Default maximum page size for list and read operations.
pub const DEFAULT_LIMIT: usize = 64;
/// Maximum accepted page size for list and read operations.
pub const MAX_LIMIT: usize = 256;
/// Maximum bytes of one projected text or tool field in a read page.
pub const MAX_FIELD_BYTES: usize = 64 * 1024;
/// Maximum serialized payload budget for one projected read page.
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// Wire request for `north.conversations.create`.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateConversationInput {
    /// Name of the new conversation.
    pub name: String,
}

/// Wire response for `north.conversations.create`.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct CreateConversationOutput {
    /// New conversation identifier.
    pub conversation: String,
    /// Effective conversation name.
    pub name: String,
}

/// Wire request for `north.conversations.list`.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListConversationsInput {
    /// Resume after this conversation identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Maximum conversations to return, 1..=256 (default 64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One listed conversation.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ConversationWire {
    /// Conversation identifier.
    pub conversation: String,
    /// Effective name when the conversation is readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the entry was isolated as unavailable.
    #[serde(default)]
    pub unavailable: bool,
}

/// Wire response for `north.conversations.list`.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ListConversationsOutput {
    /// Listed conversations in identity order.
    pub conversations: Vec<ConversationWire>,
    /// Resume token for the next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// Wire request for `north.conversations.read`.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadConversationInput {
    /// Conversation identifier.
    pub conversation: String,
    /// Resume after this physical sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    /// Maximum entries to return, 1..=256 (default 64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One tool call projection.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ToolCallWire {
    /// Native tool-call identity.
    pub call_id: String,
    /// Tool name visible to the model.
    pub name: String,
    /// Canonical JSON arguments produced by the model.
    pub arguments: String,
}

/// One tool result projection.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ToolResultWire {
    /// Native tool-call identity.
    pub call_id: String,
    /// Whether the tool reported an error.
    pub is_error: bool,
    /// Text content of the tool result.
    pub text: String,
}

/// One committed conversation entry.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct EntryWire {
    /// Physical sequence inside the active segment.
    pub sequence: u64,
    /// Native message role.
    pub role: String,
    /// Semantic application origin.
    pub provenance: String,
    /// Producing extension when provenance is an extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    /// Concatenated text parts.
    pub text: String,
    /// Tool calls emitted by this entry.
    pub tool_calls: Vec<ToolCallWire>,
    /// Tool results committed by this entry.
    pub tool_results: Vec<ToolResultWire>,
    /// Whether any projected field was shortened to the wire budget.
    pub truncated: bool,
}

/// Wire response for `north.conversations.read`.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct ReadConversationOutput {
    /// Conversation identifier.
    pub conversation: String,
    /// Committed entries in segment order.
    pub entries: Vec<EntryWire>,
    /// Resume token for the next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
}

/// Draft 2020-12 JSON Schema of the create input.
#[must_use]
pub fn create_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<CreateConversationInput>()
}

/// Draft 2020-12 JSON Schema of the serialized create output.
#[must_use]
pub fn create_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<CreateConversationOutput>()
}

/// Draft 2020-12 JSON Schema of the list input.
#[must_use]
pub fn list_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<ListConversationsInput>()
}

/// Draft 2020-12 JSON Schema of the serialized list output.
#[must_use]
pub fn list_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<ListConversationsOutput>()
}

/// Draft 2020-12 JSON Schema of the read input.
#[must_use]
pub fn read_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<ReadConversationInput>()
}

/// Draft 2020-12 JSON Schema of the serialized read output.
#[must_use]
pub fn read_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<ReadConversationOutput>()
}
