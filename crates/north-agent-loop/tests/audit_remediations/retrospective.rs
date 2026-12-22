//! Regression tests for retrospective C.7 audit findings C7-R27, C7-R28,
//! C7-R30, C7-R31, and C7-R32.
use super::stale_store::StaleNegativeResolve;
use super::{req, setup, submit_req};
use crate::support::{R, consumer, host, inference};
use norte_core::{
    Accumulated, FinishReason, MessageOrigin, MessageStatus, Part, ProviderError,
    ProviderErrorKind, Role, TextPart, Usage,
};
use north_agent_loop::{
    DeliveryPolicy, InputId, LoopError, ObserveRequest, ReconciliationState, SubmitDisposition,
    WakePolicy,
};
use north_conversations::{ConversationStore, ConversationWriter, MessageProvenance};
use north_inference_api::InferenceError;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn terminal_stream_error_persists_interrupted_partial_c7_r27() -> R {
    let provider = ProviderError::new(ProviderErrorKind::InvalidRequest, "bad request");
    let mut usage = Usage::default();
    usage.input_tokens = Some(12);
    usage.output_tokens = Some(5);
    let partial = Accumulated {
        parts: vec![
            Part::Text(TextPart::new("partial before failure")),
            Part::ToolCall(norte_core::ToolCallPart {
                call_id: norte_core::CallId::new(),
                name: norte_core::ToolName::new("never_run")?,
                arguments: serde_json::Value::Null,
                continuity: None,
            }),
        ],
        finish_reason: None,
        usage,
    };
    let (fixture, conv_a, _) = setup(
        Some("[retry]\nmax_retries = 0\n".to_owned()),
        vec![inference::Response::ErrorWithPartial(
            InferenceError::execution(norte_core::Error::Provider(Box::new(provider))),
            partial,
        )],
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let input = submit_req(conv_a, InputId::generate(), "hi");
    let result = service.run(input, CancellationToken::new()).await;
    assert!(matches!(result, Err(LoopError::Inference(_))));

    let entries = fixture.entries_for(conv_a)?;
    assert_eq!(entries.len(), 2);
    let saved = entries.last().ok_or("missing partial assistant entry")?;
    assert_eq!(saved.message.role, Role::Assistant);
    assert_eq!(saved.provenance, MessageProvenance::Model);
    assert_eq!(saved.message.parts.len(), 1);
    assert_eq!(saved.message.text(), "partial before failure");
    let origin: &MessageOrigin = saved.message.origin.as_ref().ok_or("missing origin")?;
    assert_eq!(origin.status, MessageStatus::Interrupted);
    assert_eq!(
        origin.finish_reason,
        FinishReason::Other("stream_error".to_owned())
    );
    fixture.stop().await
}

#[tokio::test]
async fn partial_exceeding_history_limit_preserves_original_error_c7_r28() -> R {
    let provider = ProviderError::new(ProviderErrorKind::InvalidRequest, "boom");
    let mut usage = Usage::default();
    usage.output_tokens = Some(9);
    let partial = Accumulated {
        parts: vec![Part::text("x".repeat(400))],
        finish_reason: None,
        usage,
    };
    let (fixture, conv_a, _) = setup(
        Some("[history]\nmax_bytes = 256\n[retry]\nmax_retries = 0\n".to_owned()),
        vec![inference::Response::ErrorWithPartial(
            InferenceError::execution(norte_core::Error::Provider(Box::new(provider))),
            partial,
        )],
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let input = submit_req(conv_a, InputId::generate(), "hi");
    let receipt = service.submit(input).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected started".into());
    };
    let result = service.await_execution(execution).await;
    assert!(matches!(result, Err(LoopError::Inference(_))));

    let page = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 64,
        })
        .await?;
    assert!(page.gap);
    assert_eq!(page.usage.total.output_tokens, Some(9));
    assert!(
        page.usage
            .attempts
            .iter()
            .all(|attempt| attempt.committed_message.is_none())
    );
    assert_eq!(fixture.entries_for(conv_a)?.len(), 1);
    fixture.stop().await
}

#[tokio::test]
async fn usage_extension_keys_are_accounted_in_ring_byte_budget_c7_r30() -> R {
    let mut usage = Usage::default();
    usage.extension.insert("k".repeat(400), 7);
    let (fixture, conv_a, _) = setup(
        Some("[observation]\nmax_bytes = 256\nmax_events_per_execution = 64\n".to_owned()),
        vec![inference::Response::TextWithUsage("done".to_owned(), usage)],
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let input = submit_req(conv_a, InputId::generate(), "hello");
    let outcome = service.run(input, CancellationToken::new()).await?;
    let page = service
        .observe(ObserveRequest {
            execution: outcome.execution,
            after: None,
            limit: 64,
        })
        .await?;
    assert!(page.gap);
    assert!(page.events.iter().all(|record| {
        !matches!(
            record.event,
            north_agent_loop::ObservationEvent::UsageUpdated { .. }
                | north_agent_loop::ObservationEvent::Terminal { .. }
        )
    }));
    assert_eq!(page.usage.total.extension.get(&"k".repeat(400)), Some(&7));
    fixture.stop().await
}

#[tokio::test]
async fn run_retains_own_record_across_eviction_c7_r31() -> R {
    let (fixture, conv_a, conv_b) = setup(
        Some("[observation]\nmax_retained_executions = 1\n".to_owned()),
        (0..8)
            .map(|i| inference::Response::Text(format!("reply-{i}")))
            .collect(),
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let mut tasks = Vec::new();
    for i in 0..8 {
        let conv = if i % 2 == 0 { conv_a } else { conv_b };
        let req = req(
            conv,
            InputId::generate(),
            &format!("msg-{i}"),
            DeliveryPolicy::Submit,
            WakePolicy::WakeIfIdle,
        );
        let svc = Arc::clone(&service);
        tasks.push(tokio::spawn(async move {
            svc.run(req, CancellationToken::new()).await
        }));
    }
    for task in tasks {
        let outcome = task.await?;
        assert!(matches!(outcome, Ok(_) | Err(LoopError::Capacity)));
    }
    fixture.stop().await
}

#[tokio::test]
async fn stale_negative_store_lookup_rechecks_after_eviction_c7_r32() -> R {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let base_store = consumer::take_store(&source.consumer_dir())?;
    let (tx, rx) = mpsc::channel();
    let wrapped = Arc::new(StaleNegativeResolve {
        inner: base_store,
        armed: AtomicBool::new(true),
        paused: Notify::new(),
        release: Mutex::new(Some(rx)),
    });
    let (fixture, conv_a, _) = setup(
        Some("[observation]\nmax_retained_executions = 1\n".to_owned()),
        (0..6)
            .map(|_| inference::Response::Text("ok".to_owned()))
            .collect(),
        Some(Arc::clone(&wrapped) as Arc<dyn ConversationStore<Writer = ConversationWriter>>),
    )
    .await?;
    let service = fixture.take_service()?;
    let duplicate_req = submit_req(conv_a, InputId::generate(), "same-input");

    let svc = Arc::clone(&service);
    let dup = duplicate_req.clone();
    let slow_submit = tokio::spawn(async move { svc.submit(dup).await });

    tokio::time::timeout(Duration::from_secs(5), wrapped.paused.notified()).await?;

    service.run(duplicate_req, CancellationToken::new()).await?;
    for _ in 0..5 {
        service
            .run(
                submit_req(conv_a, InputId::generate(), "evict"),
                CancellationToken::new(),
            )
            .await?;
    }
    tx.send(())?;

    let receipt = slow_submit.await??;
    assert!(matches!(
        receipt.disposition,
        SubmitDisposition::Duplicate(ReconciliationState::Historical { .. })
    ));
    assert_eq!(fixture.inference.requests()?.len(), 6);
    fixture.stop().await?;
    source.stop().await
}
