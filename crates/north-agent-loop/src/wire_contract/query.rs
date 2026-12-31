//! Public wire contract for read-only `north.agent-loop.query` (`0.1.0`).

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use schemars::{JsonSchema, Schema};
use serde::{Deserialize, Serialize};

/// Exact public operation name of the read-only Agent Loop query contract.
pub const QUERY_NAME: &str = "north.agent-loop.query";
/// Exact public version of the read-only Agent Loop query contract.
pub const QUERY_VERSION: &str = "0.1.0";

/// Read-only query actions over an existing execution or conversation.
///
/// Using this `ReadOnly` operation for observation polling avoids consuming
/// mutable execution slots in `Memory`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WireQueryCommand {
    /// Read one cursor-addressed page of execution observations.
    Observe {
        /// Loop execution identifier.
        execution: String,
        /// Optional exclusive event cursor to read after.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<u64>,
        /// Optional maximum event count per page.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// Query the currently active loop execution on a conversation, if any.
    Active {
        /// Conversation identifier.
        conversation: String,
    },
}

/// Draft 2020-12 JSON Schema of the query operation input.
#[must_use]
pub fn query_input_schema() -> Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<WireQueryCommand>()
}

/// Draft 2020-12 JSON Schema of the serialized query operation output.
#[must_use]
pub fn query_output_schema() -> Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<super::WireResponse>()
}
