//! Retry transport-budget accounting and cancellation during retry backoff.
#![cfg(feature = "native")]

mod support;

use norte_core::{Message, ProviderError, ProviderErrorKind, Usage};
use north_agent_loop::{
    CancelTarget, DeliveryPolicy, ExecutionPhase, InputId, LoopError, ObserveRequest,
    SubmitDisposition, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    Wait,
};
use north_inference_api::InferenceError;
use std::time::{Duration, Instant};
use support::{R, agents, host, inference, models};

fn submit_req(conversation: ConversationId, text: &str) -> SubmitRequest {
    SubmitRequest {
        conversation,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user(text),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    }
}

async fn start_fixture(
    loop_config: String,
    responses: Vec<inference::Response>,
) -> R<(host::Fixture, ConversationId)> {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        loop_config: Some(loop_config),
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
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
            name: ConversationName::new("retry-edge")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok((fixture, conversation))
}

#[tokio::test]
async fn provider_transport_retries_prevent_multiplicative_retry_storms() -> R {
    let mut err = ProviderError::new(ProviderErrorKind::Transport, "already retried by transport");
    err.transport_retries = 2;
    let (fixture, conv) = start_fixture(
        "[retry]\nmax_retries = 2\nbase_delay_ms = 5\nmax_delay_ms = 50\n".to_owned(),
        vec![
            inference::Response::ErrorWithUsage(
                InferenceError::execution(norte_core::Error::provider(err)),
                Usage::default(),
            ),
            inference::Response::Text("must-not-be-called".to_owned()),
        ],
    )
    .await?;
    let service = fixture.take_service()?;
    let receipt = service.submit(submit_req(conv, "once")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    assert!(matches!(
        service.await_execution(execution).await,
        Err(LoopError::Inference(_))
    ));
    assert_eq!(fixture.inference.requests()?.len(), 1);
    fixture.stop().await
}

#[tokio::test]
async fn cancellation_interrupts_retry_waiting_promptly() -> R {
    let mut err = ProviderError::new(ProviderErrorKind::RateLimited, "wait 10s");
    err.retry_after = Some(Duration::from_secs(10));
    let (fixture, conv) = start_fixture(
        "[retry]\nmax_retries = 2\nbase_delay_ms = 5000\nmax_delay_ms = 20000\n".to_owned(),
        vec![inference::Response::ErrorWithUsage(
            InferenceError::execution(norte_core::Error::provider(err)),
            Usage::default(),
        )],
    )
    .await?;
    let service = fixture.take_service()?;
    let receipt = service.submit(submit_req(conv, "cancel retry")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let page = service
                .observe(ObserveRequest {
                    execution,
                    after: None,
                    limit: 32,
                })
                .await?;
            if page.phase == ExecutionPhase::RetryWaiting {
                break Ok::<(), Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;

    let before = Instant::now();
    let _ = service.cancel(CancelTarget::Execution(execution)).await?;
    assert!(matches!(
        service.await_execution(execution).await,
        Err(LoopError::Cancelled)
    ));
    assert!(
        before.elapsed() < Duration::from_secs(2),
        "cancellation must interrupt retry sleep promptly"
    );
    fixture.stop().await
}

#[tokio::test]
async fn transport_cost_accumulates_and_long_hints_are_never_shortened() -> R {
    for (hint, expected) in [(None, 2), (Some(Duration::from_secs(60)), 1)] {
        let failure = || {
            let mut err = ProviderError::new(ProviderErrorKind::Transport, "transient");
            err.transport_retries = 1;
            err.retry_after = hint;
            inference::Response::ErrorWithUsage(
                InferenceError::execution(norte_core::Error::provider(err)),
                Usage::default(),
            )
        };
        let (fixture, conv) = start_fixture(
            "[retry]\nmax_retries = 3\nbase_delay_ms = 1\nmax_delay_ms = 5\n".to_owned(),
            vec![
                failure(),
                failure(),
                inference::Response::Text("extra retry".into()),
            ],
        )
        .await?;
        let service = fixture.take_service()?;
        let request = submit_req(conv, "budget");
        let SubmitDisposition::Started { execution } =
            service.submit(request.clone()).await?.disposition
        else {
            return Err("expected started".into());
        };
        assert!(matches!(
            service.await_execution(execution).await,
            Err(LoopError::Inference(_))
        ));
        assert_eq!(fixture.inference.requests()?.len(), expected);
        assert!(
            matches!(service.submit(request.clone()).await?.disposition,SubmitDisposition::Duplicate(north_agent_loop::ReconciliationState::Failed{execution:id,..}) if id==execution)
        );
        assert!(matches!(
            service
                .run(request, tokio_util::sync::CancellationToken::new())
                .await,
            Err(LoopError::Inference(_))
        ));
        let page = service
            .observe(ObserveRequest {
                execution,
                after: None,
                limit: 1,
            })
            .await?;
        assert_eq!(page.usage.attempts.len(), expected);
        assert_eq!(
            page.termination,
            Some(north_agent_loop::RunTermination::Failed)
        );
        fixture.stop().await?;
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_waits_for_pending_admission_and_provider_settlement() -> R {
    let admission = std::sync::Arc::new(inference::Gate::default());
    let provider = std::sync::Arc::new(inference::Gate::default());
    let (fixture, conv) = start_fixture(
        String::new(),
        vec![inference::Response::Admission(
            admission.clone(),
            provider.clone(),
        )],
    )
    .await?;
    let service = fixture.take_service()?;
    let SubmitDisposition::Started { execution } =
        service.submit(submit_req(conv, "hold")).await?.disposition
    else {
        return Err("expected started".into());
    };
    admission.started.notified().await;
    provider.started.notified().await;
    service.cancel(CancelTarget::Execution(execution)).await?;
    assert_eq!(service.active_execution(conv).await?, Some(execution));
    admission.release.notify_one();
    assert!(matches!(
        service.await_execution(execution).await,
        Err(LoopError::Cancelled)
    ));
    tokio::time::timeout(Duration::from_secs(5), admission.finished.notified()).await?;
    tokio::time::timeout(Duration::from_secs(5), provider.finished.notified()).await?;
    fixture.stop().await
}
