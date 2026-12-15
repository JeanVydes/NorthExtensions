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

#[test]
fn invocation_cannot_supply_a_binding_or_replay_policy() {
    assert!(serde_json::from_str::<Task>(r#"{"task":"multiply"}"#).is_ok());
    for input in [
        r#"{"task":"multiply","model":"alternate"}"#,
        r#"{"task":"multiply","provider":"alternate"}"#,
        r#"{"task":"multiply","binding":"alternate"}"#,
        r#"{"task":"multiply","continuity":"alternate"}"#,
    ] {
        assert!(serde_json::from_str::<Task>(input).is_err());
    }
}

#[test]
fn reply_has_only_the_application_answer_and_raep_ids() -> Result<(), Box<dyn std::error::Error>> {
    let reply = AgentReply {
        text: "42".into(),
        parent_execution_id: ExecutionId::new("parent")?,
        child_execution_ids: vec![ExecutionId::new("child")?],
        tool_calls: 1,
    };
    assert_eq!(
        serde_json::to_string(&reply)?,
        r#"{"text":"42","parent_execution_id":"parent","child_execution_ids":["child"],"tool_calls":1}"#
    );
    Ok(())
}
