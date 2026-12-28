//! Deletion while waiting for a writer cannot authorize a stale run.
#![cfg(feature = "native")]
mod support;

use north_agent_loop::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, CreateConversation, ItemId, OperationId, Wait,
};
use std::sync::Arc;
use std::time::Duration;
use support::{
    R, agents, host, inference, models,
    store::{Fault, Intercept},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn deleting_a_conversation_while_the_run_waits_prevents_inference() -> R {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".to_owned(),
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
            name: ConversationName::new("deletion")?,
            messages: Vec::new(),
        },
        &wait,
    )?;
    let writer = store
        .acquire_writer(conversation, &wait)?
        .ok_or("writer missing")?;
    let acquiring = Arc::new(Notify::new());
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        store: Some(Arc::new(Intercept {
            inner: Arc::clone(&store),
            fault: Fault::None,
            acquiring: Some(Arc::clone(&acquiring)),
            committed: None,
        })),
        conversations: false,
        responses: vec![inference::Response::Text("unexpected".to_owned())],
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let service = fixture.take_service()?;
    let run = tokio::spawn(async move {
        service
            .run(
                SubmitRequest {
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
                },
                CancellationToken::new(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), acquiring.notified()).await?;
    store.delete(writer, &wait)?;
    let result = tokio::time::timeout(Duration::from_secs(5), run).await??;
    assert!(matches!(
        result,
        Err(LoopError::ConversationNotFound | LoopError::Storage(_))
    ));
    assert!(matches!(fixture.inference.requests()?.as_slice(), []));
    fixture.stop().await?;
    source.stop().await?;
    Ok(())
}
