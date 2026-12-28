//! Targeted regression tests for C7-R11 (fail-closed extension authority
//! preventing User impersonation through `AgentLoopContract` and unauthorized
//! conversation delivery through `ExternalInputContract`).
#![cfg(feature = "native")]

mod support;

use norte_core::Message;
use north_agent_loop::{
    CancelTarget, DeliveryPolicy, ExternalInputRequest, InputId, LoopError, LoopExecutionId,
    ObserveRequest, RemovePendingOutcome, RunTermination, SubmitDisposition, SubmitRequest,
    WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    Wait,
};
use north_extension_api::ExtensionId;
use std::sync::Arc;
use std::time::Duration;
use support::{
    R, agents, host, inference, models,
    store::{Fault, Intercept},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "verifies both default-deny and per-conversation external-input grants in one scenario"
)]
async fn fail_closed_authority_blocks_user_impersonation_and_ungranted_conversations_c7_r11() -> R {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;

    // 1. Default config (no `[authority]` grants): extension consuming
    // AgentLoopContract or ExternalInputContract MUST be rejected.
    let unpriv = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        responses: vec![inference::Response::Text("never".to_owned())],
        scenario: "manual=true\n".to_owned(),
        unprivileged_consumer: true,
        ..host::Options::default()
    })
    .await?;
    let conv_a = ConversationId::generate();
    unpriv.read_store()?.create(
        CreateConversation {
            id: conv_a,
            operation_id: OperationId::generate(),
            name: ConversationName::new("unpriv")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let service = unpriv.take_service()?;
    let consumer_dir = unpriv
        .root
        .extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let external = support::consumer::take_external(&consumer_dir)?;

    let attempt = SubmitRequest {
        conversation: conv_a,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user("impersonated user"),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    };
    assert!(matches!(
        service.submit(attempt.clone()).await,
        Err(LoopError::Unauthorized)
    ));
    assert!(matches!(
        service.run(attempt, CancellationToken::new()).await,
        Err(LoopError::Unauthorized)
    ));
    assert!(matches!(
        service
            .cancel(CancelTarget::ActiveConversation(conv_a))
            .await,
        Err(LoopError::Unauthorized)
    ));
    assert!(matches!(
        service
            .observe(ObserveRequest {
                execution: LoopExecutionId::generate(),
                after: None,
                limit: 8,
            })
            .await,
        Err(LoopError::Unauthorized)
    ));
    assert!(matches!(
        external
            .deliver(ExternalInputRequest {
                conversation: conv_a,
                agent: None,
                input: InputId::generate(),
                operation: OperationId::generate(),
                item: ItemId::generate(),
                message: Message::user("ungranted external"),
                delivery: DeliveryPolicy::Submit,
                wake: WakePolicy::WakeIfIdle,
            })
            .await,
        Err(LoopError::Unauthorized)
    ));
    assert!(unpriv.inference.requests()?.is_empty());
    unpriv.stop().await?;

    // 2. Per-conversation grant: allowed on conv_allowed, denied on conv_denied.
    let conv_allowed = ConversationId::generate();
    let conv_denied = ConversationId::generate();
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let scoped = host::Fixture::start(host::Options {
        loop_config: Some(format!(
            "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n[[authority.external_inputs]]\nextension = \"example.loop-consumer\"\nconversations = [\"{conv_allowed}\"]\n"
        )),
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        responses: vec![inference::Response::Text("ok".to_owned())],
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    for (id, label) in [(conv_allowed, "allowed"), (conv_denied, "denied")] {
        scoped.read_store()?.create(
            CreateConversation {
                id,
                operation_id: OperationId::generate(),
                name: ConversationName::new(label)?,
                messages: Vec::new(),
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
    }
    let service = scoped.take_service()?;
    let consumer_dir = scoped
        .root
        .extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let external = support::consumer::take_external(&consumer_dir)?;

    assert!(matches!(
        external
            .deliver(ExternalInputRequest {
                conversation: conv_denied,
                agent: None,
                input: InputId::generate(),
                operation: OperationId::generate(),
                item: ItemId::generate(),
                message: Message::user("wrong conversation"),
                delivery: DeliveryPolicy::Submit,
                wake: WakePolicy::WakeIfIdle,
            })
            .await,
        Err(LoopError::Unauthorized)
    ));
    let receipt = external
        .deliver(ExternalInputRequest {
            conversation: conv_allowed,
            agent: None,
            input: InputId::generate(),
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user("granted conversation"),
            delivery: DeliveryPolicy::Submit,
            wake: WakePolicy::WakeIfIdle,
        })
        .await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected started on granted conversation".into());
    };
    assert_eq!(
        service.await_execution(execution).await?.termination,
        RunTermination::Completed
    );
    scoped.stop().await
}

#[tokio::test]
async fn failed_steer_commit_preserves_pending_steers_c7_r12() -> R {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let native = support::consumer::take_store(&source.consumer_dir())?;
    let _unused = source.take_service()?;
    let conv = ConversationId::generate();
    native.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("steer-fault")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let gate = Arc::new(inference::Gate::default());
    let fixture = host::Fixture::start(host::Options {
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        store: Some(Arc::new(Intercept {
            inner: native,
            fault: Fault::SteerUser,
            acquiring: None,
            committed: None,
        })),
        conversations: false,
        responses: vec![inference::Response::Gate(Arc::clone(&gate))],
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let service = fixture.take_service()?;
    let req =
        |input: InputId, text: &str, delivery: DeliveryPolicy, wake: WakePolicy| SubmitRequest {
            conversation: conv,
            agent: None,
            model_override: None,
            reasoning_override: None,
            input,
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user(text),
            delivery,
            wake,
        };
    let r = service
        .submit(req(
            InputId::generate(),
            "start",
            DeliveryPolicy::Submit,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Started { execution } = r.disposition else {
        return Err("expected started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    let steer_1 = InputId::generate();
    let steer_2 = InputId::generate();
    assert!(matches!(
        service
            .submit(req(steer_1, "s1", DeliveryPolicy::Steer, WakePolicy::None))
            .await?
            .disposition,
        SubmitDisposition::Steered { .. }
    ));
    assert!(matches!(
        service
            .submit(req(steer_2, "s2", DeliveryPolicy::Steer, WakePolicy::None))
            .await?
            .disposition,
        SubmitDisposition::Steered { .. }
    ));
    gate.release.notify_one();
    assert!(service.await_execution(execution).await.is_err());

    // BOTH steers remain intact in pending (neither was lost before commit!).
    assert_eq!(
        service.remove_pending(conv, steer_1).await?,
        RemovePendingOutcome::Removed
    );
    assert_eq!(
        service.remove_pending(conv, steer_2).await?,
        RemovePendingOutcome::Removed
    );
    fixture.stop().await?;
    source.stop().await
}
