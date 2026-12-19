//! Concrete RAEP request, result, and content-free lifecycle projection.
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "Schemars generates JSON Schema for concrete wire types"
)]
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
    pub(super) parent: Lifecycle,
    pub(super) children: Vec<Lifecycle>,
    pub(super) tool_calls: u8,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Lifecycle {
    pub(super) execution: String,
    pub(super) started: bool,
    pub(super) terminal: &'static str,
    pub(super) continuity_events: u32,
}

#[cfg(test)]
#[path = "../../../tests/private/wire_types.rs"]
mod tests;
