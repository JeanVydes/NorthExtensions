//! Linearized terminal-boundary tests: inputs arriving immediately before or
//! after finalization are consumed once and never lost.
#![cfg(feature = "native")]

mod support;

use norte_core::Message;
use north_agent_loop::{
    DeliveryPolicy, InputId, RunTermination, SubmitDisposition, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    Wait,
};
use std::sync::Arc;
use std::time::Duration;
use support::{R, agents, host, inference, models};

fn req(
    conversation: ConversationId,
    text: &str,
    delivery: DeliveryPolicy,
    wake: WakePolicy,
) -> SubmitRequest {
    SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user(text),
        delivery,
        wake,
    }
}

#[tokio::test]
async fn terminal_boundary_steer_before_finish_and_wake_after_finish_lose_nothing() -> R {
    let gate = Arc::new(inference::Gate::default());
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        responses: vec![
            inference::Response::Gate(Arc::clone(&gate)),
            inference::Response::Text("after-boundary-steer".to_owned()),
            inference::Response::Text("after-idle-wake".to_owned()),
        ],
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let conv = ConversationId::generate();
    fixture.read_store()?.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("boundary")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let service = fixture.take_service()?;

    let first = service
        .submit(req(
            conv,
            "initial",
            DeliveryPolicy::Submit,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Started { execution } = first.disposition else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    // Arrive immediately before final inference completes: consumed once inside
    // the active execution before finalization.
    let before_finish = service
        .submit(req(
            conv,
            "arrived-before-finish",
            DeliveryPolicy::Steer,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    assert_eq!(
        before_finish.disposition,
        SubmitDisposition::Steered { active: execution }
    );
    gate.release.notify_one();

    let first_done = service.await_execution(execution).await?;
    assert_eq!(first_done.termination, RunTermination::Completed);
    assert_eq!(first_done.inferences, 2);

    // Arrive immediately after finalization: starts a fresh execution.
    let after_finish = service
        .submit(req(
            conv,
            "arrived-after-finish",
            DeliveryPolicy::Steer,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Started {
        execution: second_exec,
    } = after_finish.disposition
    else {
        return Err("expected Started after terminal boundary".into());
    };
    let second_done = service.await_execution(second_exec).await?;
    assert_eq!(second_done.termination, RunTermination::Completed);
    assert_eq!(fixture.inference.requests()?.len(), 3);
    fixture.stop().await
}
