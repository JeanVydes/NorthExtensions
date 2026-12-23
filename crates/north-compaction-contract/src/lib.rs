//! Public wire contract for the North compaction operations.
//!
//! Owns only the stable request/response DTOs and exact contract identities
//! for `north.compaction.compact` and `north.compaction.status`. It links no
//! server implementation, store or runtime dependency.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schemas for typed boundary DTOs"
)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Exact public operation name of manual compaction.
pub const COMPACT_NAME: &str = "north.compaction.compact";
/// Exact public version of manual compaction.
pub const COMPACT_VERSION: &str = "0.1.0";
/// Exact public operation name of compaction status.
pub const STATUS_NAME: &str = "north.compaction.status";
/// Exact public version of compaction status.
pub const STATUS_VERSION: &str = "0.1.0";

/// Wire request for `north.compaction.compact`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompactWireInput {
    /// Target conversation identifier.
    pub conversation: String,
}

/// Wire response for `north.compaction.compact`.
#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CompactWireOutput {
    /// Transition committed atomically on an idle conversation.
    Applied {
        /// Target conversation identifier.
        conversation: String,
        /// Predecessor segment identifier.
        from_segment: String,
        /// Newly committed successor segment identifier.
        to_segment: String,
        /// Number of leading messages replaced.
        covered_prefix_len: usize,
    },
    /// Conversation writer is busy; validated candidate is queued for next turn boundary.
    Prepared {
        /// Target conversation identifier.
        conversation: String,
        /// Pre-allocated successor segment identifier.
        successor: String,
        /// Number of leading messages covered.
        covered_prefix_len: usize,
    },
}

/// Wire request for `north.compaction.status`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusWireInput {}

/// Prompt-free wire response for `north.compaction.status`.
#[derive(Serialize, JsonSchema)]
pub struct StatusWireOutput {
    /// Total preparations started.
    pub preparations_started: u64,
    /// Total candidates validated and ready.
    pub candidates_ready: u64,
    /// Total candidates invalidated.
    pub candidates_invalidated: u64,
    /// Total transitions committed.
    pub compactions_applied: u64,
    /// Total fallbacks executed.
    pub fallbacks_executed: u64,
    /// Total failed attempts.
    pub failures: u64,
    /// Currently active background preparations.
    pub active_preparations: usize,
    /// Currently retained candidates.
    pub retained_candidates: usize,
    /// Currently retained candidate bytes.
    pub retained_bytes: usize,
    /// Cumulative compaction input tokens.
    pub compaction_input_tokens: Option<u64>,
    /// Cumulative compaction output tokens.
    pub compaction_output_tokens: Option<u64>,
}
/// Draft 2020-12 JSON Schema of the manual compaction input.
#[must_use]
pub fn compact_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<CompactWireInput>()
}

/// Draft 2020-12 JSON Schema of the serialized manual compaction output.
#[must_use]
pub fn compact_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<CompactWireOutput>()
}

/// Draft 2020-12 JSON Schema of the status input.
#[must_use]
pub fn status_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<StatusWireInput>()
}

/// Draft 2020-12 JSON Schema of the serialized status output.
#[must_use]
pub fn status_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<StatusWireOutput>()
}
