//! C.7 execution ownership, immediate bounded tool settlement (AL-01..AL-03),
//! stale cancellation isolation, and caller-abandonment reconnection.
#![cfg(feature = "native")]

mod support;

use norte_core::{Message, Part};
use north_agent_loop::{
    CancelOutcome, CancelTarget, DeliveryPolicy, ExecutionPhase, InputId, LoopError,
    ObservationEvent, ObserveRequest, RunTermination, SubmitDisposition, SubmitRequest,
    ToolSettlementKind, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId,
    MessageProvenance, OperationId, PageLimit, ReadRequest, Wait,
};
use std::time::Duration;
use support::{R, agents, host, inference, models, tools};

fn submit_req(conversation: ConversationId, prompt: &str) -> SubmitRequest {
    SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user(prompt),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    }
}

async fn setup_with_tools(
    loop_config: Option<String>,
    gate_tool: bool,
    responses: Vec<inference::Response>,
) -> R<(host::Fixture, ConversationId)> {
    let mut registry = agents::Registry::new();
    let mut agent = agents::definition("primary")?;
    agent.tools.include = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    registry.add(agent);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        loop_config,
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        tools: vec![tools::ProviderConfig {
            extension: "example.tool-provider-a".to_owned(),
            tool: "echo".to_owned(),
            group: "filesystem".to_owned(),
            fail: false,
            delay_ms: 0,
            cancel: false,
            gate: gate_tool,
        }],
        responses,
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let conversation = ConversationId::generate();
    fixture.read_store()?.create(
        CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: ConversationName::new("settlement")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok((fixture, conversation))
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "verifies mid-batch cancellation settles active and unstarted calls immediately"
)]
async fn cancelling_mid_tool_batch_settles_active_and_unstarted_calls_immediately() -> R {
    let (fixture, conv) = setup_with_tools(
        None,
        true,
        vec![inference::Response::Calls(vec![
            inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"first"}"#)?,
            },
            inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"second"}"#)?,
            },
        ])],
    )
    .await?;
    let gate = support::gate::Gate::take(&fixture.root.extension_dir(
        &north_extension_api::ExtensionId::new("example.tool-provider-a")?,
    ))?;
    let service = fixture.take_service()?;
    let receipt = service.submit(submit_req(conv, "run two tools")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    let cancelled = service.cancel(CancelTarget::Execution(execution)).await?;
    assert_eq!(cancelled, CancelOutcome::Signalled { execution });
    tokio::time::timeout(Duration::from_secs(5), gate.cancelled.notified()).await?;
    gate.release()?;

    let outcome =
        tokio::time::timeout(Duration::from_secs(5), service.await_execution(execution)).await??;
    assert_eq!(outcome.termination, RunTermination::Cancelled);
    assert_eq!(outcome.tool_calls, 1);

    // AL-C13 (C7-R01): first completed tool preserves real output; second stays unstarted.
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-a")?,
        vec!["first".to_owned()]
    );
    let store = fixture.read_store()?;
    let snap = store
        .head(conv, &Wait::new(Duration::from_secs(5)))?
        .ok_or("missing head")?;
    let entries = store
        .read(
            ReadRequest {
                snapshot: snap,
                after: None,
                limit: PageLimit::new(64)?,
            },
            &Wait::new(Duration::from_secs(5)),
        )?
        .entries;
    let calls: Vec<_> = entries
        .iter()
        .flat_map(|e| e.message.tool_calls())
        .map(|c| c.call_id)
        .collect();
    let results: Vec<_> = entries
        .iter()
        .flat_map(|e| &e.message.parts)
        .filter_map(|p| match p {
            Part::ToolResult(r) => Some((r.call_id, r.is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(results.len(), 2);
    let [first_res, second_res] = results.as_slice() else {
        return Err("expected two tool results".into());
    };
    assert!(!first_res.1, "completed tool output must be preserved");
    assert!(second_res.1, "unstarted tool must settle as error");
    let tool_prov = MessageProvenance::Extension {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    let loop_prov = MessageProvenance::Extension {
        extension: north_extension_api::ExtensionId::new("north.agent-loop")?,
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    assert_eq!(entries.get(2).ok_or("first entry")?.provenance, tool_prov);
    assert_eq!(entries.get(3).ok_or("second entry")?.provenance, loop_prov);

    let page = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 128,
        })
        .await?;
    assert_eq!(page.phase, ExecutionPhase::Terminal);
    assert!(page.events.iter().any(|r| matches!(
        r.event,
        ObservationEvent::ToolSettled {
            status: ToolSettlementKind::Completed,
            ..
        }
    )));
    assert!(page.events.iter().any(|r| matches!(
        r.event,
        ObservationEvent::ToolSettled {
            status: ToolSettlementKind::NotExecuted,
            ..
        }
    )));
    fixture.stop().await
}

#[tokio::test]
async fn oversized_tool_batch_settles_all_committed_calls_without_execution() -> R {
    let (fixture, conv) = setup_with_tools(
        Some("[execution]\nmax_tool_calls = 1\n".to_owned()),
        false,
        vec![inference::Response::Calls(vec![
            inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"a"}"#)?,
            },
            inference::Call {
                name: "echo".to_owned(),
                arguments: serde_json::from_str(r#"{"text":"b"}"#)?,
            },
        ])],
    )
    .await?;
    let service = fixture.take_service()?;
    let receipt = service.submit(submit_req(conv, "two tools")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::ToolCallLimit);
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-a")?,
        Vec::<String>::new()
    );

    let store = fixture.read_store()?;
    let snap = store
        .head(conv, &Wait::new(Duration::from_secs(5)))?
        .ok_or("missing head")?;
    let entries = store
        .read(
            ReadRequest {
                snapshot: snap,
                after: None,
                limit: PageLimit::new(64)?,
            },
            &Wait::new(Duration::from_secs(5)),
        )?
        .entries;
    let settled_results: usize = entries
        .iter()
        .flat_map(|e| &e.message.parts)
        .filter(|p| matches!(p, Part::ToolResult(r) if r.is_error))
        .count();
    assert_eq!(settled_results, 2);
    fixture.stop().await
}

#[tokio::test]
async fn stale_cancel_does_not_hit_newer_execution_and_dropped_await_preserves_work() -> R {
    let gate = std::sync::Arc::new(inference::Gate::default());
    let (fixture, conv) = setup_with_tools(
        None,
        false,
        vec![
            inference::Response::Text("first".to_owned()),
            inference::Response::Gate(std::sync::Arc::clone(&gate)),
        ],
    )
    .await?;
    let service = fixture.take_service()?;

    let first_receipt = service.submit(submit_req(conv, "one")).await?;
    let SubmitDisposition::Started { execution: first } = first_receipt.disposition else {
        return Err("expected first Started".into());
    };
    assert_eq!(
        service.await_execution(first).await?.termination,
        RunTermination::Completed
    );

    let second_receipt = service.submit(submit_req(conv, "two")).await?;
    let SubmitDisposition::Started { execution: second } = second_receipt.disposition else {
        return Err("expected second Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    // Drop an awaiter future: owned execution must keep running.
    let waiter = {
        let svc = std::sync::Arc::clone(&service);
        tokio::spawn(async move { svc.await_execution(second).await })
    };
    waiter.abort();
    let _ = waiter.await;

    // Stale cancellation targeting `first` must NOT cancel `second`.
    assert_eq!(
        service.cancel(CancelTarget::Execution(first)).await?,
        CancelOutcome::AlreadyTerminal {
            execution: first,
            termination: RunTermination::Completed,
        }
    );
    assert_eq!(service.active_execution(conv).await?, Some(second));

    gate.release.notify_one();
    let reconnected = service.await_execution(second).await?;
    assert_eq!(reconnected.termination, RunTermination::Completed);
    assert!(matches!(
        service
            .observe(ObserveRequest {
                execution: north_agent_loop::LoopExecutionId::generate(),
                after: None,
                limit: 8,
            })
            .await,
        Err(LoopError::ExecutionNotFound)
    ));
    fixture.stop().await
}
