//! Contract and schema verification for `north.agent-loop.execute@0.3.0` and
//! `north.agent-loop.catalog@0.1.0`.
#![cfg(feature = "wire-contract")]

use north_agent_loop::wire_contract::{
    CATALOG_NAME, CATALOG_VERSION, EXECUTE_NAME, EXECUTE_VERSION, QUERY_NAME, QUERY_VERSION,
    WireBudgetConfidence, WireCatalogResponse, WireCommand, WireEvent, WireModelOverride,
    WireQueryCommand, WireReasoningOverride, WireSessionPolicy, WireToolStream,
    catalog_input_schema, catalog_output_schema, execute_input_schema, execute_output_schema,
    query_input_schema, query_output_schema,
};

#[test]
fn wire_contract_versions_and_schemas_expose_new_fields() -> Result<(), Box<dyn std::error::Error>>
{
    assert_eq!(EXECUTE_NAME, "north.agent-loop.execute");
    assert_eq!(EXECUTE_VERSION, "0.3.0");
    assert_eq!(QUERY_NAME, "north.agent-loop.query");
    assert_eq!(QUERY_VERSION, "0.1.0");
    assert_eq!(CATALOG_NAME, "north.agent-loop.catalog");
    assert_eq!(CATALOG_VERSION, "0.1.0");

    let query = WireQueryCommand::Observe {
        execution: "exec-1".to_owned(),
        after: Some(3),
        limit: Some(64),
    };
    let query_json = serde_json::to_string(&query)?;
    assert!(query_json.contains("\"action\":\"observe\""));
    assert!(serde_json::to_string(&query_input_schema())?.contains("observe"));
    assert!(serde_json::to_string(&query_output_schema())?.contains("events"));
    assert!(
        serde_json::from_str::<WireQueryCommand>(
            r#"{"action":"active","conversation":"c","extra":1}"#
        )
        .is_err()
    );

    let cmd = WireCommand::Submit {
        conversation: "01955555-5555-7555-8555-555555555555".to_owned(),
        agent: Some("build".to_owned()),
        model: Some(WireModelOverride::Model {
            provider: "openai".to_owned(),
            model: "gpt-test/v1".to_owned(),
        }),
        reasoning: Some(WireReasoningOverride::Effort {
            effort: "high".to_owned(),
        }),
        task: Some("hi".to_owned()),
        parts: None,
        delivery: None,
        wake: None,
        input_id: None,
    };
    let json = serde_json::to_string(&cmd)?;
    assert!(json.contains("\"provider\":\"openai\""));
    assert!(json.contains("\"model\":\"gpt-test/v1\""));
    assert!(json.contains("\"effort\":\"high\""));

    let budget = WireEvent::ContextBudgetUpdated {
        used_tokens: Some(1200),
        limit_tokens: Some(10000),
        remaining_tokens: Some(8800),
        percent_used: Some(12),
        confidence: WireBudgetConfidence::Exact,
        source: "usage".to_owned(),
    };
    let budget_json = serde_json::to_string(&budget)?;
    assert!(budget_json.contains("\"context-budget-updated\""));
    assert!(budget_json.contains("\"confidence\":\"exact\""));

    let progress = WireEvent::ToolProgress {
        call_id: "c1".to_owned(),
        stream: WireToolStream::Stderr,
        message: "warn".to_owned(),
    };
    assert!(serde_json::to_string(&progress)?.contains("\"stream\":\"stderr\""));

    let settled = WireEvent::ToolSettled {
        call_id: "c1".to_owned(),
        status: "completed".to_owned(),
        duration_ms: 42,
    };
    assert!(serde_json::to_string(&settled)?.contains("\"duration_ms\":42"));

    let catalog = WireCatalogResponse {
        session_policy: WireSessionPolicy::WorkspaceAllAuthorized,
        default_agent: None,
        default_binding: Some("primary".to_owned()),
        agents: Vec::new(),
        bindings: Vec::new(),
        tools: Vec::new(),
    };
    assert!(serde_json::to_string(&catalog)?.contains("\"workspace_all_authorized\""));

    assert!(serde_json::to_string(&execute_input_schema())?.contains("model"));
    assert!(serde_json::to_string(&execute_output_schema())?.contains("context-budget-updated"));
    assert!(serde_json::to_string(&catalog_input_schema())?.contains("object"));
    assert!(serde_json::to_string(&catalog_output_schema())?.contains("session_policy"));
    Ok(())
}
