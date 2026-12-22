//! Concurrency regression tests for C7-R31 (eviction stress) and C7-R32
//! (deterministic stale negative store lookup).
use super::stale_store::StaleNegativeResolve;
use super::{req, setup, submit_req};
use crate::support::{R, consumer, host, inference};
use north_agent_loop::{
    DeliveryPolicy, InputId, LoopError, ObserveRequest, ReconciliationState, SubmitDisposition,
    WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, ConversationWriter, CreateConversation,
    OperationId, Wait,
};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn run_retains_own_record_across_eviction_c7_r31() -> R {
    let source = host::Fixture::start(host::Options {
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let store = consumer::take_store(&source.consumer_dir())?;
    let mut convs = Vec::new();
    for i in 0..8 {
        let id = ConversationId::generate();
        store.create(
            CreateConversation {
                id,
                operation_id: OperationId::generate(),
                name: ConversationName::new(format!("r31-{i}"))?,
                messages: Vec::new(),
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
        convs.push(id);
    }
    let (fixture, _, _) = setup(
        Some(
            "[execution]\nmax_concurrent_runs = 8\n[observation]\nmax_retained_executions = 1\n"
                .to_owned(),
        ),
        (0..8)
            .map(|i| inference::Response::Text(format!("reply-{i}")))
            .collect(),
        Some(store),
    )
    .await?;
    let service = fixture.take_service()?;
    let mut tasks = Vec::new();
    for (i, conv) in convs.into_iter().enumerate() {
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
    let mut executions = Vec::new();
    for task in tasks {
        executions.push(task.await??.execution);
    }
    let mut evicted = 0_usize;
    for execution in executions {
        if matches!(
            service
                .observe(ObserveRequest {
                    execution,
                    after: None,
                    limit: 4,
                })
                .await,
            Err(LoopError::ExecutionNotFound)
        ) {
            evicted = evicted.saturating_add(1);
        }
    }
    assert_eq!(evicted, 7);
    fixture.stop().await?;
    source.stop().await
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
