//! Application request and result transported by RAEP.
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "Schemars generates JSON Schema for concrete wire types"
)]
use raep_types::ExecutionId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub(super) task: String,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct AgentReply {
    pub(super) text: String,
    pub(super) parent_execution_id: ExecutionId,
    pub(super) child_execution_ids: Vec<ExecutionId>,
    pub(super) tool_calls: u8,
}

#[cfg(test)]
#[path = "../../../tests/private/wire_types.rs"]
mod tests;
