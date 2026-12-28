//! Corruption is local to one conversation and never rewritten by the loop.
#![cfg(feature = "native")]
mod support;

use north_agent_loop::{DeliveryPolicy, InputId, LoopError, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    SegmentId, Wait,
};
use std::io::Write as _;
use std::time::Duration;
use support::{R, agents, host, inference, models};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn corrupt_history_does_not_block_or_modify_an_independent_conversation() -> R {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        responses: vec![inference::Response::Text("valid".to_owned())],
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let store = fixture.read_store()?;
    let bad = ConversationId::generate();
    let good = ConversationId::generate();
    for id in [bad, good] {
        store.create(
            CreateConversation {
                id,
                operation_id: OperationId::generate(),
                name: ConversationName::new("isolation")?,
                messages: Vec::new(),
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
    }
    let path = fixture
        .conversation_root()
        .join("data")
        .join(bad.to_string())
        .join(format!("{}.jsonl", SegmentId::root(bad)));
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"invalid complete record\n")?;
    let damaged = std::fs::read(&path)?;
    let service = fixture.take_service()?;
    for (conversation, valid) in [(bad, false), (good, true)] {
        let result = service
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
            .await;
        if valid {
            assert!(result.is_ok());
        } else {
            assert!(matches!(result, Err(LoopError::Storage(_))));
        }
    }
    assert_eq!(std::fs::read(&path)?, damaged);
    assert_eq!(fixture.inference.requests()?.len(), 1);
    fixture.stop().await
}
