//! Contract identity, serde shape and derived schema of compaction wire DTOs.
use north_compaction::contract::{
    COMPACT_NAME, COMPACT_VERSION, CompactWireInput, STATUS_NAME, STATUS_VERSION, StatusWireInput,
    compact_input_schema, compact_output_schema, status_input_schema, status_output_schema,
};

#[test]
fn compaction_contract_identity_and_schema() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        (COMPACT_NAME, COMPACT_VERSION),
        ("north.compaction.compact", "0.1.0")
    );
    assert_eq!(
        (STATUS_NAME, STATUS_VERSION),
        ("north.compaction.status", "0.1.0")
    );
    let input: CompactWireInput = serde_json::from_str(r#"{"conversation":"c"}"#)?;
    assert_eq!(input.conversation, "c");
    let _: StatusWireInput = serde_json::from_str("{}")?;
    assert!(serde_json::to_string(&compact_input_schema())?.contains("conversation"));
    assert!(serde_json::to_string(&compact_output_schema())?.contains("status"));
    assert!(serde_json::to_string(&status_input_schema())?.contains("object"));
    assert!(serde_json::to_string(&status_output_schema())?.contains("compactions_applied"));
    Ok(())
}
