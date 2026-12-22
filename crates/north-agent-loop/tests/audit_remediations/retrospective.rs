//! Regression tests for retrospective C.7 audit findings C7-R27, C7-R28,
//! C7-R30, and C7-R33.
use super::{setup, submit_req};
use crate::support::{R, inference};
use norte_core::{
    Accumulated, FinishReason, MessageOrigin, MessageStatus, Part, ProviderError,
    ProviderErrorKind, Role, TextPart, Usage,
};
use north_agent_loop::{InputId, LoopError, ObserveRequest, SubmitDisposition};
use north_conversations::MessageProvenance;
use north_inference_api::InferenceError;
use std::sync::Arc;
use std::time::Duration;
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
async fn partial_preserved_when_cancelled_during_retry_backoff_c7_r33() -> R {
    let provider = ProviderError::new(ProviderErrorKind::RateLimited, "slow down");
    let mut usage = Usage::default();
    usage.output_tokens = Some(6);
    let partial = Accumulated {
        parts: vec![Part::Text(TextPart::new("before backoff"))],
        finish_reason: None,
        usage,
    };
    let (fixture, conv_a, _) = setup(
        Some("[retry]\nmax_retries = 1\nbase_delay_ms = 5000\nmax_delay_ms = 10000\n".to_owned()),
        vec![inference::Response::ErrorWithPartial(
            InferenceError::execution(norte_core::Error::Provider(Box::new(provider))),
            partial,
        )],
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let cancel = CancellationToken::new();
    let svc = Arc::clone(&service);
    let token = cancel.clone();
    let run_task = tokio::spawn(async move {
        svc.run(submit_req(conv_a, InputId::generate(), "hi"), token)
            .await
    });

    let mut saw_retry = false;
    for _ in 0..200 {
        if let Some(exec) = service.active_execution(conv_a).await?
            && let Ok(page) = service
                .observe(ObserveRequest {
                    execution: exec,
                    after: None,
                    limit: 64,
                })
                .await
            && page.events.iter().any(|record| {
                matches!(
                    record.event,
                    north_agent_loop::ObservationEvent::RetryScheduled { .. }
                )
            })
        {
            saw_retry = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(saw_retry, "did not observe RetryScheduled before timeout");
    cancel.cancel();

    let result = run_task.await?;
    assert!(matches!(result, Err(LoopError::Cancelled)));
    assert_eq!(fixture.inference.requests()?.len(), 1);
    let entries = fixture.entries_for(conv_a)?;
    assert_eq!(entries.len(), 2);
    let saved = entries.last().ok_or("missing partial assistant entry")?;
    assert_eq!(saved.provenance, MessageProvenance::Model);
    assert_eq!(saved.message.text(), "before backoff");
    let origin: &MessageOrigin = saved.message.origin.as_ref().ok_or("missing origin")?;
    assert_eq!(origin.status, MessageStatus::Interrupted);
    assert_eq!(origin.finish_reason, FinishReason::Cancelled);
    fixture.stop().await
}
