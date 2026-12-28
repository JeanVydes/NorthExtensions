//! Caller abandonment and physical settlement.
#![cfg(feature = "native")]
mod support;
use north_agent_loop::{AgentLoop, DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    StoreError, Wait,
};
use std::sync::Arc;
use std::time::Duration;
use support::{R, agents, host, inference, models, tools};
use tokio_util::sync::CancellationToken;

struct Setup {
    fixture: host::Fixture,
    gate: Arc<support::gate::Gate>,
    service: Arc<dyn AgentLoop>,
    conversation: ConversationId,
}

impl Setup {
    async fn new() -> R<Self> {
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
            loop_config: Some("[execution]\nmax_concurrent_runs = 1\n".to_owned()),
            agents: registry.with_default("primary")?,
            models: catalog.with_default("primary")?,
            tools: vec![tools::ProviderConfig {
                extension: "example.tool-provider-a".to_owned(),
                tool: "echo".to_owned(),
                group: "filesystem".to_owned(),
                fail: false,
                delay_ms: 0,
                cancel: false,
                gate: true,
            }],
            responses: vec![
                inference::Response::Calls(vec![inference::Call {
                    name: "echo".to_owned(),
                    arguments: serde_json::from_str(r#"{"text":"payload"}"#)?,
                }]),
                inference::Response::Text("after".to_owned()),
            ],
            scenario: "manual=true\n".to_owned(),
            ..host::Options::default()
        })
        .await?;
        let gate = support::gate::Gate::take(&fixture.root.extension_dir(
            &north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        ))?;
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
        let service = fixture.take_service()?;
        Ok(Self {
            fixture,
            gate,
            service,
            conversation,
        })
    }

    fn request(&self) -> SubmitRequest {
        SubmitRequest {
            conversation: self.conversation,
            agent: None,
            model_override: None,
            reasoning_override: None,
            operation: OperationId::generate(),
            item: ItemId::generate(),
            input: InputId::generate(),
            delivery: DeliveryPolicy::Submit,
            wake: WakePolicy::WakeIfIdle,
            message: norte_core::Message::user("hello"),
        }
    }

    async fn start(
        &self,
    ) -> R<tokio::task::JoinHandle<Result<north_agent_loop::RunOutcome, LoopError>>> {
        let service = Arc::clone(&self.service);
        let request = self.request();
        let task =
            tokio::spawn(async move { service.run(request, CancellationToken::new()).await });
        tokio::time::timeout(Duration::from_secs(10), self.gate.started.notified()).await?;
        Ok(task)
    }
}

#[tokio::test]
async fn dropping_the_caller_retains_authority_until_the_worker_settles() -> R {
    let setup = Setup::new().await?;
    let caller = setup.start().await?;
    caller.abort();
    assert!(caller.await.is_err());
    tokio::time::timeout(Duration::from_secs(10), setup.gate.cancelled.notified()).await?;
    assert!(matches!(
        setup
            .service
            .run(setup.request(), CancellationToken::new())
            .await,
        Err(LoopError::Capacity)
    ));

    let store = setup.fixture.read_store()?;
    let conversation = setup.conversation;
    let blocked = tokio::task::spawn_blocking(move || {
        store.acquire_writer(conversation, &Wait::new(Duration::from_millis(50)))
    })
    .await?;
    assert!(matches!(blocked, Err(StoreError::TimedOut)));
    setup.gate.release()?;
    tokio::time::timeout(Duration::from_secs(10), setup.gate.finished.notified()).await?;
    let store = setup.fixture.read_store()?;
    tokio::task::spawn_blocking(move || {
        let writer = store
            .acquire_writer(conversation, &Wait::new(Duration::from_secs(5)))?
            .ok_or(StoreError::SnapshotUnavailable)?;
        store.release_writer(writer)
    })
    .await??;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match setup
                .service
                .run(setup.request(), CancellationToken::new())
                .await
            {
                Err(LoopError::Capacity) => tokio::task::yield_now().await,
                result => break result,
            }
        }
    })
    .await??;
    assert_eq!(
        tools::calls(&setup.fixture.root, "example.tool-provider-a")?,
        vec!["payload"]
    );
    setup.fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn shutdown_waits_for_an_uncooperative_worker() -> R {
    let setup = Setup::new().await?;
    let caller = setup.start().await?;
    let request = setup.request();
    let service = Arc::clone(&setup.service);
    let shutdown = tokio::spawn(async move {
        setup
            .fixture
            .stop()
            .await
            .map_err(|error| error.to_string())
    });
    tokio::time::timeout(Duration::from_secs(10), setup.gate.cancelled.notified()).await?;
    assert!(!shutdown.is_finished(), "shutdown released a live worker");
    assert!(matches!(
        service.run(request, CancellationToken::new()).await,
        Err(LoopError::ShuttingDown)
    ));
    setup.gate.release()?;
    tokio::time::timeout(Duration::from_secs(10), setup.gate.finished.notified()).await?;
    shutdown.await??;
    assert!(matches!(caller.await?, Err(LoopError::ShuttingDown)));
    Ok(())
}

#[tokio::test]
async fn shutdown_drains_an_abandoned_run() -> R {
    let setup = Setup::new().await?;
    let caller = setup.start().await?;
    caller.abort();
    assert!(caller.await.is_err());
    tokio::time::timeout(Duration::from_secs(10), setup.gate.cancelled.notified()).await?;
    let service = Arc::clone(&setup.service);
    let request = setup.request();
    let shutdown = tokio::spawn(async move {
        setup
            .fixture
            .stop()
            .await
            .map_err(|error| error.to_string())
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let result = service
                .run(
                    SubmitRequest {
                        conversation: request.conversation,
                        agent: request.agent.clone(),
                        model_override: None,
                        reasoning_override: None,
                        operation: request.operation,
                        item: request.item,
                        input: InputId::generate(),
                        delivery: DeliveryPolicy::Submit,
                        wake: WakePolicy::WakeIfIdle,
                        message: request.message.clone(),
                    },
                    CancellationToken::new(),
                )
                .await;
            match result {
                Err(LoopError::ShuttingDown) => break,
                Err(LoopError::Capacity) => tokio::task::yield_now().await,
                other => assert!(matches!(other, Err(LoopError::Capacity))),
            }
        }
    })
    .await?;
    assert!(!shutdown.is_finished());
    setup.gate.release()?;
    tokio::time::timeout(Duration::from_secs(10), setup.gate.finished.notified()).await?;
    shutdown.await??;
    Ok(())
}

#[tokio::test]
async fn revoked_tool_results_are_never_disclosed_or_reexecuted() -> R {
    let setup = Setup::new().await?;
    let caller = setup.start().await?;
    let execution = setup
        .service
        .active_execution(setup.conversation)
        .await?
        .ok_or("missing execution")?;
    let progress = || async {
        let page = setup
            .service
            .observe(north_agent_loop::ObserveRequest {
                execution,
                after: None,
                limit: 128,
            })
            .await?;
        Ok::<_, LoopError>(
            page.events
                .into_iter()
                .filter_map(|r| match r.event {
                    north_agent_loop::ObservationEvent::ToolProgress { message, .. } => {
                        Some(message)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(progress().await?, ["before revoke"]);
    setup.gate.revoke();
    assert_eq!(progress().await?, Vec::<String>::new());
    setup.gate.release()?;
    let result = tokio::time::timeout(Duration::from_secs(10), caller).await??;
    assert!(matches!(result, Err(LoopError::DisclosureDenied)));
    assert_eq!(progress().await?, Vec::<String>::new());
    setup.gate.restore();
    assert_eq!(progress().await?, ["before revoke"]);
    setup.gate.revoke();
    setup
        .service
        .run(setup.request(), CancellationToken::new())
        .await?;
    let requests = setup.fixture.inference.requests()?;
    let [_, resumed] = requests.as_slice() else {
        return Err("expected two inferences".into());
    };
    let results: Vec<_> = resumed
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|part| {
            if let norte_core::Part::ToolResult(result) = part {
                Some(result)
            } else {
                None
            }
        })
        .collect();
    let [result] = results.as_slice() else {
        return Err("expected one repaired result".into());
    };
    assert!(result.is_error);
    assert_eq!(
        tools::calls(&setup.fixture.root, "example.tool-provider-a")?,
        vec!["payload"]
    );
    setup.fixture.stop().await?;
    Ok(())
}

#[tokio::test]
async fn disclosure_revocation_alone_blocks_result_after_physical_execution() -> R {
    let setup = Setup::new().await?;
    let caller = setup.start().await?;
    let execution = setup
        .service
        .active_execution(setup.conversation)
        .await?
        .ok_or("missing execution")?;
    setup.gate.revoke_disclosure();
    assert!(setup.gate.disclosure_revoked());
    assert!(!setup.gate.revoked());
    setup.gate.release()?;
    let result = tokio::time::timeout(Duration::from_secs(10), caller).await??;
    assert!(matches!(result, Err(LoopError::DisclosureDenied)));
    let page = setup
        .service
        .observe(north_agent_loop::ObserveRequest {
            execution,
            after: None,
            limit: 128,
        })
        .await?;
    assert!(
        page.events.iter().any(|record| matches!(
            record.event,
            north_agent_loop::ObservationEvent::ToolSettled {
                status: north_agent_loop::ToolSettlementKind::DisclosureDenied,
                ..
            }
        )),
        "expected ToolSettlementKind::DisclosureDenied event, got {:?}",
        page.events
    );
    assert_eq!(
        tools::calls(&setup.fixture.root, "example.tool-provider-a")?,
        vec!["payload"],
        "physical effect remained recorded even though disclosure was denied"
    );
    setup.fixture.stop().await?;
    Ok(())
}
