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

#[test]
fn repl_client_wire_payloads_match_canonical_contracts() -> Result<(), Box<dyn std::error::Error>> {
    // Exact submit payloads emitted by north-cli (text + overrides + delivery/wake).
    for (model_json, reasoning_json, delivery) in [
        (
            r#"{"mode":"binding","binding":"primary"}"#,
            r#"{"mode":"auto"}"#,
            "submit",
        ),
        (
            r#"{"mode":"model","provider":"openrouter","model":"org/m:free"}"#,
            r#"{"mode":"off"}"#,
            "steer",
        ),
        (
            r#"{"mode":"binding","binding":"alt"}"#,
            r#"{"mode":"effort","effort":"high"}"#,
            "enqueue",
        ),
        (
            r#"{"mode":"binding","binding":"alt"}"#,
            r#"{"mode":"budget","tokens":1024}"#,
            "interrupt",
        ),
    ] {
        let payload = format!(
            r#"{{"action":"submit","conversation":"c1","agent":"coder","model":{model_json},"reasoning":{reasoning_json},"task":"hi","delivery":"{delivery}","wake":"wake-if-idle"}}"#
        );
        let cmd: WireCommand = serde_json::from_str(&payload)?;
        assert!(matches!(cmd, WireCommand::Submit { .. }));
    }

    // Exact multimodal parts payload (text + uploaded blob reference).
    let multimodal = r#"{"action":"submit","conversation":"c1","agent":"coder","parts":[{"type":"text","text":"see"},{"type":"media","kind":"image","mime":"image/png","source":{"source":"blob","id":"01955555-5555-7555-8555-555555555555"}}],"delivery":"submit","wake":"wake-if-idle"}"#;
    let cmd: WireCommand = serde_json::from_str(multimodal)?;
    assert!(matches!(cmd, WireCommand::Submit { parts: Some(_), .. }));

    // Cancel and read-only query payloads used by north-cli.
    assert!(matches!(
        serde_json::from_str::<WireCommand>(r#"{"action":"cancel","execution":"e1"}"#)?,
        WireCommand::Cancel { .. }
    ));
    assert!(matches!(
        serde_json::from_str::<WireQueryCommand>(r#"{"action":"active","conversation":"c1"}"#)?,
        WireQueryCommand::Active { .. }
    ));
    assert!(matches!(
        serde_json::from_str::<WireQueryCommand>(
            r#"{"action":"observe","execution":"e1","after":2,"limit":64}"#
        )?,
        WireQueryCommand::Observe { .. }
    ));

    // Catalog policy round-trips for all active session policies.
    for policy in [
        WireSessionPolicy::Fixed {
            agent: "coder".to_owned(),
        },
        WireSessionPolicy::WorkspaceAllowList {
            agents: ["coder".to_owned()].into_iter().collect(),
        },
        WireSessionPolicy::WorkspaceAllAuthorized,
    ] {
        let cat = WireCatalogResponse {
            session_policy: policy.clone(),
            default_agent: Some("coder".to_owned()),
            default_binding: Some("primary".to_owned()),
            agents: Vec::new(),
            bindings: Vec::new(),
            tools: Vec::new(),
        };
        let decoded: WireCatalogResponse = serde_json::from_str(&serde_json::to_string(&cat)?)?;
        assert_eq!(decoded.session_policy, policy);
    }

    // Observation event variants consumed by north-cli's viewport.
    for raw in [
        r#"{"event":"phase-changed","phase":"running"}"#,
        r#"{"event":"provisional-text-delta","index":0,"text":"hi"}"#,
        r#"{"event":"provisional-reasoning-delta","index":0,"text":"th"}"#,
        r#"{"event":"provisional-tool-call-started","index":0,"call_id":"c","name":"shell"}"#,
        r#"{"event":"tool-started","call_id":"c","name":"shell"}"#,
        r#"{"event":"tool-progress","call_id":"c","stream":"stdout","message":"ok"}"#,
        r#"{"event":"tool-settled","call_id":"c","status":"completed","duration_ms":5}"#,
        r#"{"event":"context-budget-updated","used_tokens":10,"limit_tokens":100,"remaining_tokens":90,"percent_used":10,"confidence":"exact","source":"usage"}"#,
        r#"{"event":"context-compacted","from_segment":"s1","to_segment":"s2","covered_messages":4,"strategy":"summary"}"#,
        r#"{"event":"retry-scheduled","retry_attempt":1,"delay_ms":50,"reason":"rate_limited"}"#,
        r#"{"event":"retry-started","retry_attempt":1}"#,
        r#"{"event":"message-committed","reference":{"conversation":"c","segment":"s","item":"i"},"provenance":"model","extension":null}"#,
        r#"{"event":"terminal","outcome":{"execution":"e","conversation":"c","revision":1,"last_assistant":null,"termination":"completed","inferences":1,"tool_calls":0,"input_tokens":10,"output_tokens":5,"reasoning_tokens":null,"cache_read_tokens":null,"cache_write_tokens":null,"audio_input_tokens":null,"audio_output_tokens":null,"extension":{},"attempts":[]}}"#,
    ] {
        let _: WireEvent = serde_json::from_str(raw)?;
    }
    Ok(())
}
