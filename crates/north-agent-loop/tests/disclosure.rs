//! Revocation between a durable tool result and the next inference.
#![cfg(feature = "native")]
mod support;

use north_agent_loop::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, CreateConversation, ItemId, OperationId, Wait,
};
use std::sync::Arc;
use std::time::Duration;
use support::store::{CommitBarrier, Fault, Intercept};
use support::{R, agents, host, inference, models, tools};
use tokio_util::sync::CancellationToken;

fn providers() -> Vec<tools::ProviderConfig> {
    [
        ("example.tool-provider-a", true),
        ("example.tool-provider-b", false),
    ]
    .into_iter()
    .map(|(extension, gate)| tools::ProviderConfig {
        extension: extension.into(),
        tool: "echo".into(),
        group: "filesystem".into(),
        fail: false,
        delay_ms: 0,
        cancel: false,
        gate,
    })
    .collect()
}

fn agents_and_models() -> R<(agents::Registry, models::Catalog)> {
    let mut agent = agents::definition("primary")?;
    agent.tools.include = vec![north_tools::ToolSelector::Group {
        extension: north_extension_api::ExtensionId::new("example.tool-provider-a")?,
        group: north_tools::ToolGroupId::new("filesystem")?,
    }];
    let mut registry = agents::Registry::new();
    registry.add(agent);
    registry.add(agents::definition("secondary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    Ok((
        registry.with_default("primary")?,
        catalog.with_default("primary")?,
    ))
}

fn assert_persisted(
    store: &dyn north_conversations::ConversationStore<Writer = north_conversations::ConversationWriter>,
    conversation: ConversationId,
    wait: &Wait,
) -> R {
    let head = store.head(conversation, wait)?.ok_or("head")?;
    let page = store.read(
        north_conversations::ReadRequest {
            snapshot: head,
            after: None,
            limit: north_conversations::PageLimit::new(100)?,
        },
        wait,
    )?;
    assert!(page.entries.iter().any(|entry| {
        entry.message.role == norte_core::Role::Tool
            && entry
                .evidence
                .disclosures
                .iter()
                .any(|disclosure| disclosure.tool.is_some())
    }));
    Ok(())
}

#[tokio::test]
async fn committed_results_require_live_original_provider_on_every_dispatch() -> R {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".into(),
        ..host::Options::default()
    })
    .await?;
    let store = support::consumer::take_store(&source.consumer_dir())?;
    let _service = source.take_service()?;
    let conversation = ConversationId::generate();
    let wait = Wait::new(Duration::from_secs(5));
    store.create(
        CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: ConversationName::new("disclosure")?,
            messages: Vec::new(),
        },
        &wait,
    )?;
    let (registry, catalog) = agents_and_models()?;
    let barrier = Arc::new(CommitBarrier::new());
    let fixture = host::Fixture::start(host::Options {
        agents: registry,
        models: catalog,
        store: Some(Arc::new(Intercept {
            inner: Arc::clone(&store),
            fault: Fault::None,
            acquiring: None,
            committed: Some(Arc::clone(&barrier)),
        })),
        conversations: false,
        tools: providers(),
        responses: vec![
            inference::Response::Calls(vec![inference::Call {
                name: "echo".into(),
                arguments: serde_json::from_str(r#"{"text":"payload"}"#)?,
            }]),
            inference::Response::Text("continued".into()),
        ],
        scenario: "manual=true\n".into(),
        ..host::Options::default()
    })
    .await?;
    let gate = support::gate::Gate::take(&fixture.root.extension_dir(
        &north_extension_api::ExtensionId::new("example.tool-provider-a")?,
    ))?;
    let service = fixture.take_service()?;
    let request = || SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        operation: OperationId::generate(),
        item: ItemId::generate(),
        input: InputId::generate(),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
        message: norte_core::Message::user("hello"),
    };
    let first = request();
    let running = {
        let service = Arc::clone(&service);
        tokio::spawn(async move { service.run(first, CancellationToken::new()).await })
    };
    let timeout = Duration::from_secs(10);
    tokio::time::timeout(timeout, gate.started.notified()).await?;
    gate.release()?;
    tokio::time::timeout(timeout, barrier.committed.notified()).await?;
    gate.revoke();
    barrier.release()?;
    assert!(matches!(running.await?, Err(LoopError::DisclosureDenied)));
    assert_eq!(fixture.inference.requests()?.len(), 1);
    assert_persisted(&*store, conversation, &wait)?;
    let switched = || {
        let mut request = request();
        request.agent = Some(north_agents::AgentId::new("secondary")?);
        Ok::<_, Box<dyn std::error::Error>>(request)
    };
    assert!(matches!(
        service.run(switched()?, CancellationToken::new()).await,
        Err(LoopError::DisclosureDenied)
    ));
    assert_eq!(fixture.inference.requests()?.len(), 1);
    gate.restore();
    service.run(switched()?, CancellationToken::new()).await?;
    assert_eq!(fixture.inference.requests()?.len(), 2);
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-a")?,
        vec!["payload"]
    );
    assert_eq!(
        tools::calls(&fixture.root, "example.tool-provider-b")?,
        Vec::<String>::new()
    );
    fixture.stop().await?;
    source.stop().await?;
    Ok(())
}
