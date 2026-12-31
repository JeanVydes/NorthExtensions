//! Contract identity, serde shape and derived schema of the Agent Loop wire DTOs.
#![cfg(feature = "wire-contract")]
use north_agent_loop::wire_contract::{
    EXECUTE_NAME, EXECUTE_VERSION, WireCommand, WireResponse, execute_input_schema,
    execute_output_schema,
};

#[test]
fn contract_identity_and_schema_actions_are_stable() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(EXECUTE_NAME, "north.agent-loop.execute");
    assert_eq!(EXECUTE_VERSION, "0.3.0");
    let input = serde_json::to_string(&execute_input_schema())?;
    for action in [
        "run",
        "submit",
        "cancel",
        "remove-pending",
        "observe",
        "active",
        "await",
    ] {
        assert!(
            input.contains(&format!("\"const\":\"{action}\"")),
            "missing action {action} in input schema"
        );
    }
    let output = serde_json::to_string(&execute_output_schema())?;
    for kind in [
        "outcome",
        "receipt",
        "cancel",
        "remove-pending",
        "observation",
        "active",
    ] {
        assert!(
            output.contains(&format!("\"const\":\"{kind}\"")),
            "missing kind {kind}"
        );
    }
    let decoded: WireCommand = serde_json::from_str(r#"{"action":"active","conversation":"c"}"#)?;
    assert!(matches!(&decoded, WireCommand::Active { conversation } if conversation == "c"));
    let encoded = serde_json::to_string(&decoded)?;
    assert!(encoded.contains("\"active\""));
    let response: WireResponse = serde_json::from_str(r#"{"kind":"active","execution":null}"#)?;
    assert!(matches!(response, WireResponse::Active { execution: None }));
    let response: WireResponse =
        serde_json::from_str(r#"{"kind":"remove-pending","status":"removed"}"#)?;
    assert!(matches!(response, WireResponse::RemovePending { status } if status == "removed"));
    Ok(())
}
