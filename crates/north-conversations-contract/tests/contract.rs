//! Contract identity, serde shape and derived schema of conversation wire DTOs.
use north_conversations_contract::{
    CREATE_NAME, CREATE_VERSION, CreateConversationInput, CreateConversationOutput, LIST_NAME,
    LIST_VERSION, ListConversationsInput, READ_NAME, READ_VERSION, ReadConversationInput,
    create_input_schema, create_output_schema, list_input_schema, list_output_schema,
    read_input_schema, read_output_schema,
};

#[test]
fn conversations_contract_identity_and_schema() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        (CREATE_NAME, CREATE_VERSION),
        ("north.conversations.create", "0.1.0")
    );
    assert_eq!(
        (LIST_NAME, LIST_VERSION),
        ("north.conversations.list", "0.1.0")
    );
    assert_eq!(
        (READ_NAME, READ_VERSION),
        ("north.conversations.read", "0.1.0")
    );
    let input: CreateConversationInput = serde_json::from_str(r#"{"name":"demo"}"#)?;
    assert_eq!(input.name, "demo");
    let output = CreateConversationOutput {
        conversation: "c".into(),
        name: "demo".into(),
    };
    assert!(serde_json::to_string(&output)?.contains("demo"));
    let _: ListConversationsInput = serde_json::from_str("{}")?;
    let _: ReadConversationInput = serde_json::from_str(r#"{"conversation":"c"}"#)?;
    for schema in [
        serde_json::to_string(&create_input_schema())?,
        serde_json::to_string(&create_output_schema())?,
        serde_json::to_string(&list_input_schema())?,
        serde_json::to_string(&list_output_schema())?,
        serde_json::to_string(&read_input_schema())?,
        serde_json::to_string(&read_output_schema())?,
    ] {
        assert!(schema.contains("\"type\":\"object\""), "{schema}");
    }
    Ok(())
}
