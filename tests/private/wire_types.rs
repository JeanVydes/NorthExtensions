use super::Task;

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
