//! Streaming observation, retry accounting and incremental history bounds.
#![cfg(feature = "native")]

mod support;

use norte_core::{
    Accumulated, ContinuityFragment, ContinuityScope, ContinuitySemantics, FinishReason, Message,
    Part, ProviderError, ProviderErrorKind, StreamEvent, Usage, WireFamily,
};
use north_agent_loop::{
    AttemptStatus, CancelTarget, DeliveryPolicy, ExecutionPhase, InputId, LoopError,
    ObservationEvent, ObserveRequest, RetryReason, RunTermination, SubmitDisposition,
    SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    Wait,
};
use north_inference_api::InferenceError;
use std::sync::Arc;
use std::time::Duration;
use support::{R, agents, host, inference, models};

fn usage(input: u64, output: u64) -> Usage {
    let mut u = Usage::default();
    u.input_tokens = Some(input);
    u.output_tokens = Some(output);
    u
}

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
    loop_config: Option<String>,
    responses: Vec<inference::Response>,
) -> R<(host::Fixture, ConversationId)> {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let fixture = host::Fixture::start(host::Options {
        loop_config,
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
            name: ConversationName::new("observe")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok((fixture, conversation))
}

#[tokio::test]
async fn transient_retries_preserve_failed_usage_and_permanent_errors_never_retry() -> R {
    let mut rate_err = ProviderError::new(ProviderErrorKind::RateLimited, "slow down");
    rate_err.retry_after = Some(Duration::from_millis(5));
    let transport_err = ProviderError::new(ProviderErrorKind::Transport, "reset");
    let quota_err = ProviderError::new(ProviderErrorKind::QuotaExceeded, "out of quota");

    let (fixture, conv) = start_fixture(
        Some("[retry]\nmax_retries = 3\nbase_delay_ms = 5\nmax_delay_ms = 50\n".to_owned()),
        vec![
            inference::Response::ErrorWithUsage(
                InferenceError::execution(norte_core::Error::provider(rate_err)),
                usage(10, 2),
            ),
            inference::Response::ErrorWithUsage(
                InferenceError::execution(norte_core::Error::provider(transport_err)),
                usage(11, 3),
            ),
            inference::Response::TextWithUsage("recovered".to_owned(), usage(12, 8)),
            inference::Response::ErrorWithUsage(
                InferenceError::execution(norte_core::Error::provider(quota_err)),
                usage(7, 1),
            ),
        ],
    )
    .await?;
    let service = fixture.take_service()?;

    let receipt = service.submit(submit_req(conv, "retry me")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::Completed);
    assert_eq!(outcome.inferences, 1);
    let [a0, a1, a2] = outcome.usage.attempts.as_slice() else {
        return Err("expected 3 attempts".into());
    };
    assert_eq!(a0.status, AttemptStatus::Failed);
    assert_eq!(a1.status, AttemptStatus::Failed);
    assert_eq!(a2.status, AttemptStatus::Completed);
    assert!(a2.committed_message.is_some());
    assert_eq!(outcome.usage.total.input_tokens, Some(33));
    assert_eq!(outcome.usage.total.output_tokens, Some(13));
    assert_eq!(fixture.inference.requests()?.len(), 3);

    let page = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 128,
        })
        .await?;
    assert!(page.events.iter().any(|r| matches!(
        r.event,
        ObservationEvent::RetryScheduled {
            retry_attempt: 1,
            reason: RetryReason::RateLimited,
            ..
        }
    )));
    assert!(page.events.iter().any(|r| matches!(
        r.event,
        ObservationEvent::RetryScheduled {
            retry_attempt: 2,
            reason: RetryReason::Transport,
            ..
        }
    )));

    let perm_receipt = service.submit(submit_req(conv, "permanent")).await?;
    let SubmitDisposition::Started { execution: perm } = perm_receipt.disposition else {
        return Err("expected Started".into());
    };
    let perm_res = service.await_execution(perm).await;
    assert!(matches!(perm_res, Err(LoopError::Inference(_))));
    assert_eq!(fixture.inference.requests()?.len(), 4);
    fixture.stop().await
}

#[tokio::test]
async fn streaming_observation_hides_continuity_reports_gaps_and_retains_cancelled_usage() -> R {
    let secret_frag = ContinuityFragment::new(
        WireFamily::new("opaque.wire")?,
        ContinuityScope::Any,
        1,
        ContinuitySemantics::Append,
        b"SECRET_OPAQUE_CONTINUITY".to_vec(),
    );
    let gate = Arc::new(inference::Gate::default());
    let (fixture, conv) = start_fixture(
        Some("[observation]\nmax_events_per_execution = 1\n".to_owned()),
        vec![
            inference::Response::StreamEvents {
                events: vec![
                    StreamEvent::TextDelta {
                        index: 0,
                        text: "hello ".into(),
                    },
                    StreamEvent::ReasoningDelta {
                        index: 1,
                        text: "thinking".into(),
                    },
                    StreamEvent::Continuity {
                        index: 1,
                        fragment: secret_frag,
                    },
                    StreamEvent::TextDelta {
                        index: 0,
                        text: "world".into(),
                    },
                ],
                result: Accumulated {
                    parts: vec![Part::text("hello world")],
                    finish_reason: Some(FinishReason::Stop),
                    usage: usage(5, 4),
                },
                gap: false,
            },
            inference::Response::GateWithUsage {
                gate: Arc::clone(&gate),
                partial_usage: usage(21, 9),
                text: "halfway".into(),
            },
        ],
    )
    .await?;
    let service = fixture.take_service()?;

    let receipt = service.submit(submit_req(conv, "stream")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::Completed);

    let page = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 16,
        })
        .await?;
    assert_eq!(page.phase, ExecutionPhase::Terminal);
    assert!(page.gap);
    assert!(page.outcome.is_some());
    let debug_dump = format!("{:?}", page.events);
    assert!(!debug_dump.contains("SECRET_OPAQUE_CONTINUITY"));

    let cancel_receipt = service.submit(submit_req(conv, "cancel-usage")).await?;
    let SubmitDisposition::Started {
        execution: cancelled_exec,
    } = cancel_receipt.disposition
    else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;
    let _ = service
        .cancel(CancelTarget::Execution(cancelled_exec))
        .await?;
    let cancel_res = service.await_execution(cancelled_exec).await;
    assert!(matches!(cancel_res, Err(LoopError::Cancelled)));

    let cancel_page = service
        .observe(ObserveRequest {
            execution: cancelled_exec,
            after: None,
            limit: 16,
        })
        .await?;
    assert!(cancel_page.gap);
    assert!(
        !cancel_page
            .events
            .iter()
            .any(|r| matches!(r.event, ObservationEvent::UsageUpdated { .. }))
    );
    assert_eq!(cancel_page.usage.total, usage(21, 9));
    check_partial(&fixture.entries_for(conv)?, &cancel_page)?;
    fixture.stop().await
}

fn check_partial(
    entries: &[north_conversations::MessageEntry],
    cancel_page: &north_agent_loop::ObservationPage,
) -> R {
    let last = entries.last().ok_or("missing partial")?;
    assert_eq!(last.message.text(), "halfway");
    assert_eq!(
        last.provenance,
        north_conversations::MessageProvenance::Model
    );
    assert!(last.evidence.is_empty());
    assert_eq!(
        last.message.origin.as_ref().map(|o| o.status),
        Some(norte_core::MessageStatus::Interrupted)
    );
    assert_eq!(
        cancel_page
            .usage
            .attempts
            .last()
            .and_then(|a| a.committed_message),
        Some(last.reference)
    );
    Ok(())
}

#[tokio::test]
async fn incremental_history_limit_stops_growth_during_active_run() -> R {
    let (fixture, conv) = start_fixture(
        Some("[history]\nmax_messages = 1\n".to_owned()),
        vec![inference::Response::Text(
            "would exceed max_messages".to_owned(),
        )],
    )
    .await?;
    let service = fixture.take_service()?;
    let receipt = service.submit(submit_req(conv, "one")).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::HistoryLimit);
    fixture.stop().await
}
