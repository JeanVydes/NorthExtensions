//! Observable ownership, admission and retention boundaries.
use super::{req, setup, submit_req};
use crate::support::{R, inference};
use north_agent_loop::{
    DeliveryPolicy, InputId, LoopError, ReconciliationState, RemovePendingOutcome,
    SubmitDisposition, WakePolicy,
};
use north_conversations::ConversationId;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn abandoning_duplicate_does_not_cancel_owner_or_schedule_rejected_work() -> R {
    let gate = Arc::new(inference::Gate::default());
    let (fixture, a, b) = setup(
        Some("[execution]\nmax_concurrent_runs=1\n".into()),
        vec![
            inference::Response::Gate(gate.clone()),
            inference::Response::Text("next".into()),
        ],
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let first = submit_req(a, InputId::generate(), "owner");
    let SubmitDisposition::Started { execution } = service.submit(first.clone()).await?.disposition
    else {
        return Err("missing owner".into());
    };
    gate.started.notified().await;
    assert!(
        matches!(service.submit(first.clone()).await?.disposition,SubmitDisposition::Duplicate(ReconciliationState::Active{execution:id,..}) if id==execution)
    );
    let mut duplicate = service.run(first, CancellationToken::new());
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(duplicate.as_mut().poll(cx).is_pending()))
            .await
    );
    drop(duplicate);
    let rejected = req(
        b,
        InputId::generate(),
        "rejected",
        DeliveryPolicy::Enqueue,
        WakePolicy::WakeIfIdle,
    );
    assert!(matches!(
        service
            .run(rejected.clone(), CancellationToken::new())
            .await,
        Err(LoopError::Capacity)
    ));
    assert_eq!(
        service.remove_pending(b, rejected.input).await?,
        RemovePendingOutcome::NotFound
    );
    for _ in 0..32 {
        let pending = req(
            ConversationId::generate(),
            InputId::generate(),
            "discard",
            DeliveryPolicy::Enqueue,
            WakePolicy::WakeIfIdle,
        );
        let receipt = service.submit(pending).await?;
        assert_eq!(
            service
                .remove_pending(receipt.conversation, receipt.input)
                .await?,
            RemovePendingOutcome::Removed
        );
    }
    gate.release.notify_one();
    service.await_execution(execution).await?;
    let next = req(
        b,
        InputId::generate(),
        "next",
        DeliveryPolicy::Enqueue,
        WakePolicy::WakeIfIdle,
    );
    let SubmitDisposition::Started { execution } = service.submit(next).await?.disposition else {
        return Err("permit not returned".into());
    };
    service.await_execution(execution).await?;
    assert_eq!(fixture.inference.requests()?.len(), 2);
    assert_eq!(
        fixture
            .entries_for(b)?
            .first()
            .ok_or("missing next")?
            .message
            .text(),
        "next"
    );
    fixture.stop().await
}

#[tokio::test]
async fn historical_items_do_not_restart_after_both_retention_windows_expire() -> R {
    let (fixture, a, _) = setup(
        Some("[observation]\nmax_retained_executions=1\n".into()),
        (0..6)
            .map(|_| inference::Response::Text("ok".into()))
            .collect(),
        None,
    )
    .await?;
    let service = fixture.take_service()?;
    let original = submit_req(a, InputId::generate(), "first");
    service
        .run(original.clone(), CancellationToken::new())
        .await?;
    for _ in 0..5 {
        service
            .run(
                submit_req(a, InputId::generate(), "later"),
                CancellationToken::new(),
            )
            .await?;
    }
    assert!(
        matches!(service.submit(original.clone()).await?.disposition,SubmitDisposition::Duplicate(ReconciliationState::Historical{reference}) if reference.item_id==original.item)
    );
    let mut changed = original;
    changed.message = norte_core::Message::user("changed");
    assert!(matches!(
        service.submit(changed).await,
        Err(LoopError::InputConflict)
    ));
    assert_eq!(fixture.inference.requests()?.len(), 6);
    fixture.stop().await
}

#[tokio::test]
async fn native_bounds_apply_before_queueing_and_release_on_removal() -> R {
    let (fixture, a, _) = setup(Some("[history]\nmax_bytes=1024\n".into()), vec![], None).await?;
    let service = fixture.take_service()?;
    let pending = || {
        req(
            a,
            InputId::generate(),
            &"x".repeat(600),
            DeliveryPolicy::Enqueue,
            WakePolicy::None,
        )
    };
    for message in [
        norte_core::Message::user("x".repeat(4 * 1024 * 1024 + 1)),
        norte_core::Message::new(
            norte_core::Role::User,
            vec![norte_core::Part::text("x"); 65],
        ),
    ] {
        let mut invalid = pending();
        invalid.message = message;
        assert!(matches!(
            service.submit(invalid).await,
            Err(LoopError::InvalidInput)
        ));
    }
    let first = service.submit(pending()).await?;
    assert!(matches!(
        service.submit(pending()).await,
        Err(LoopError::PendingQueueFull)
    ));
    assert_eq!(
        service.remove_pending(a, first.input).await?,
        RemovePendingOutcome::Removed
    );
    service.submit(pending()).await?;
    assert_eq!(fixture.inference.requests()?.len(), 0);
    fixture.stop().await
}

use crate::support::{
    consumer, host,
    store::{CommitBarrier, Fault, Intercept},
};

async fn boundary(
    fault: Fault,
) -> R<(
    host::Fixture,
    host::Fixture,
    ConversationId,
    ConversationId,
    Arc<CommitBarrier>,
)> {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".into(),
        ..host::Options::default()
    })
    .await?;
    let store = consumer::take_store(&source.consumer_dir())?;
    let barrier = Arc::new(CommitBarrier::new());
    let (fixture, a, b) = setup(
        Some("[execution]\nmax_concurrent_runs=1\n".into()),
        vec![
            inference::Response::Text("first".into()),
            inference::Response::Text("next".into()),
        ],
        Some(Arc::new(Intercept {
            inner: store,
            fault,
            acquiring: None,
            committed: Some(barrier.clone()),
        })),
    )
    .await?;
    Ok((source, fixture, a, b, barrier))
}

#[tokio::test]
async fn writer_release_hands_the_last_permit_to_waiting_conversation() -> R {
    let (source, fixture, a, b, barrier) = boundary(Fault::Release).await?;
    let service = fixture.take_service()?;
    let first = service
        .submit(submit_req(a, InputId::generate(), "first"))
        .await?;
    let SubmitDisposition::Started { execution } = first.disposition else {
        return Err("missing owner".into());
    };
    barrier.committed.notified().await;
    let next = req(
        b,
        InputId::generate(),
        "next",
        DeliveryPolicy::Enqueue,
        WakePolicy::WakeIfIdle,
    );
    let receipt = service.submit(next.clone()).await?;
    assert!(matches!(
        receipt.disposition,
        SubmitDisposition::Queued { .. }
    ));
    barrier.release()?;
    service.await_execution(execution).await?;
    let receipt = service.submit(next).await?;
    match receipt.disposition {
        SubmitDisposition::Duplicate(ReconciliationState::Active { execution, .. }) => {
            service.await_execution(execution).await?;
        }
        SubmitDisposition::Duplicate(ReconciliationState::Committed {
            outcome: Some(_), ..
        }) => {}
        other => return Err(format!("lost handoff {other:?}").into()),
    }
    assert_eq!(fixture.inference.requests()?.len(), 2);
    fixture.stop().await?;
    source.stop().await
}

#[tokio::test]
async fn shutdown_drains_registered_admission_and_prevents_late_dispatch() -> R {
    let (source, fixture, a, _, barrier) = boundary(Fault::Admission).await?;
    let service = fixture.take_service()?;
    let mut submit = service.submit(submit_req(a, InputId::generate(), "pending"));
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(submit.as_mut().poll(cx).is_pending()))
            .await
    );
    barrier.committed.notified().await;
    let mut shutdown = Box::pin(fixture.stop());
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(shutdown.as_mut().poll(cx).is_pending()))
            .await
    );
    barrier.release()?;
    shutdown.await?;
    assert!(matches!(submit.await, Err(LoopError::ShuttingDown)));
    assert_eq!(service.active_execution(a).await?, None);
    assert_eq!(source.entries_for(a)?.len(), 0);
    source.stop().await
}
