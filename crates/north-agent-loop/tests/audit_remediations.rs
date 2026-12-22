//! Targeted regression tests for independent C.7 audit findings:
//! C7-R03 (starvation-free round-robin fairness), C7-R04 (effective bounded
//! input-identity reclamation with long-lived pending entries), C7-R05
//! (semantic equivalence conflict detection on duplicate `InputId`), C7-R06
//! (immutable retained terminal errors), C7-R07 (byte-bounded observation
//! ring), and C7-R12 (commit-before-remove steering under storage failure).
#![cfg(feature = "native")]

mod support;

use norte_core::{Accumulated, FinishReason, Message, Part, StreamEvent};
use north_agent_loop::{
    DeliveryPolicy, InputId, LoopError, ObserveRequest, RemovePendingOutcome, RunTermination,
    SubmitDisposition, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId, OperationId,
    Wait,
};
use north_inference_api::InferenceError;
use std::sync::Arc;
use std::time::Duration;
use support::{R, agents, host, inference, models};

fn req(
    conv: ConversationId,
    input: InputId,
    text: &str,
    delivery: DeliveryPolicy,
    wake: WakePolicy,
) -> SubmitRequest {
    SubmitRequest {
        conversation: conv,
        agent: None,
        input,
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user(text),
        delivery,
        wake,
    }
}

fn submit_req(conv: ConversationId, input: InputId, text: &str) -> SubmitRequest {
    req(
        conv,
        input,
        text,
        DeliveryPolicy::Submit,
        WakePolicy::WakeIfIdle,
    )
}

async fn setup(
    loop_config: Option<String>,
    responses: Vec<inference::Response>,
    store: Option<Arc<dyn ConversationStore<Writer = north_conversations::ConversationWriter>>>,
) -> R<(host::Fixture, ConversationId, ConversationId)> {
    let mut registry = agents::Registry::new();
    registry.add(agents::definition("primary")?);
    let mut catalog = models::Catalog::new();
    catalog.add("primary", "acme/edge", "family/model-a")?;
    let has_custom = store.is_some();
    let fixture = host::Fixture::start(host::Options {
        loop_config,
        agents: registry.with_default("primary")?,
        models: catalog.with_default("primary")?,
        responses,
        store,
        conversations: !has_custom,
        scenario: "manual=true\n".to_owned(),
        ..host::Options::default()
    })
    .await?;
    let conv_a = ConversationId::generate();
    let conv_b = ConversationId::generate();
    let active_store = support::consumer::take_store(&fixture.consumer_dir())?;
    for (id, label) in [(conv_a, "a"), (conv_b, "b")] {
        active_store.create(
            CreateConversation {
                id,
                operation_id: OperationId::generate(),
                name: ConversationName::new(label)?,
                messages: Vec::new(),
            },
            &Wait::new(Duration::from_secs(5)),
        )?;
    }
    Ok((fixture, conv_a, conv_b))
}

#[tokio::test]
async fn round_robin_handoff_prevents_single_permit_starvation_c7_r03() -> R {
    let first_gate = Arc::new(inference::Gate::default());
    let second_gate = Arc::new(inference::Gate::default());
    let (fixture, conv_a, conv_b) = setup(
        Some("[execution]\nmax_concurrent_runs = 1\n".to_owned()),
        vec![
            inference::Response::Gate(Arc::clone(&first_gate)),
            inference::Response::Gate(Arc::clone(&second_gate)),
            inference::Response::Text("a-second".to_owned()),
        ],
        None,
    )
    .await?;
    let service = fixture.take_service()?;

    let r1 = service
        .submit(req(
            conv_a,
            InputId::generate(),
            "a-1",
            DeliveryPolicy::Submit,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let SubmitDisposition::Started { execution: exec_a1 } = r1.disposition else {
        return Err("expected a-1 started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), first_gate.started.notified()).await?;

    // Queue a second input on conv_a AND an input on conv_b while the single
    // global permit is held by conv_a.
    let _ = service
        .submit(req(
            conv_a,
            InputId::generate(),
            "a-2",
            DeliveryPolicy::Enqueue,
            WakePolicy::WakeIfIdle,
        ))
        .await?;
    let _ = service
        .submit(req(
            conv_b,
            InputId::generate(),
            "b-1",
            DeliveryPolicy::Enqueue,
            WakePolicy::WakeIfIdle,
        ))
        .await?;

    first_gate.release.notify_one();
    assert_eq!(
        service.await_execution(exec_a1).await?.termination,
        RunTermination::Completed
    );

    // Next execution MUST belong to conv_b (not conv_a's queued a-2)!
    tokio::time::timeout(Duration::from_secs(5), second_gate.started.notified()).await?;
    assert!(service.active_execution(conv_b).await?.is_some());
    assert!(service.active_execution(conv_a).await?.is_none());
    second_gate.release.notify_one();
    fixture.stop().await
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "sequential integration test sharing one composed loop instance for C7-R04..C7-R07"
)]
async fn conflict_detection_immutable_errors_and_byte_bounded_ring_c7_r04_to_r07() -> R {
    let big_delta = "x".repeat(200);
    let mut responses = vec![
        inference::Response::StreamEvents {
            events: vec![
                StreamEvent::TextDelta {
                    index: 0,
                    text: big_delta.clone(),
                },
                StreamEvent::TextDelta {
                    index: 0,
                    text: big_delta.clone(),
                },
                StreamEvent::TextDelta {
                    index: 0,
                    text: big_delta,
                },
            ],
            result: Accumulated {
                parts: vec![Part::text("done")],
                finish_reason: Some(FinishReason::Stop),
                ..Accumulated::default()
            },
            gap: false,
        },
        inference::Response::Error(InferenceError::InvalidRequest),
    ];
    for idx in 0..10 {
        responses.push(inference::Response::Text(format!("ok-{idx}")));
    }
    let (fixture, conv_a, conv_b) = setup(
        Some(
            "[observation]\nmax_retained_executions = 1\nmax_events_per_execution = 64\nmax_bytes = 512\n"
                .to_owned(),
        ),
        responses,
        None,
    )
    .await?;
    let service = fixture.take_service()?;

    // C7-R05 + C7-R07: semantic conflict detection and byte-bounded observation.
    let id = InputId::generate();
    let first = submit_req(conv_a, id, "alpha");
    let receipt = service.submit(first.clone()).await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected started".into());
    };
    assert_eq!(
        service.await_execution(execution).await?.termination,
        RunTermination::Completed
    );
    let page = service
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 64,
        })
        .await?;
    assert!(page.gap, "byte budget eviction must set gap=true");
    assert!(
        page.events.len() < 4,
        "retained events must respect 512-byte budget"
    );

    let mut changed_text = first.clone();
    changed_text.message = Message::user("beta");
    assert!(matches!(
        service.submit(changed_text).await,
        Err(LoopError::InputConflict)
    ));
    let mut changed_policy = first.clone();
    changed_policy.delivery = DeliveryPolicy::Steer;
    assert!(matches!(
        service.submit(changed_policy).await,
        Err(LoopError::InputConflict)
    ));
    assert!(matches!(
        service.submit(first).await?.disposition,
        SubmitDisposition::Duplicate(_)
    ));

    // C7-R06: repeated await_execution returns the exact immutable error.
    let fail_rec = service
        .submit(submit_req(conv_a, InputId::generate(), "fail"))
        .await?;
    let SubmitDisposition::Started {
        execution: fail_exec,
    } = fail_rec.disposition
    else {
        return Err("expected started".into());
    };
    assert!(matches!(
        service.await_execution(fail_exec).await,
        Err(LoopError::Inference(_))
    ));
    assert!(matches!(
        service.await_execution(fail_exec).await,
        Err(LoopError::Inference(_))
    ));

    // C7-R04: long-lived Pending input on conv_b does NOT block terminal eviction.
    let pending_id = InputId::generate();
    let _ = service
        .submit(req(
            conv_b,
            pending_id,
            "hold",
            DeliveryPolicy::Enqueue,
            WakePolicy::None,
        ))
        .await?;
    for _ in 0..6 {
        let r = service
            .submit(submit_req(conv_a, InputId::generate(), "turn"))
            .await?;
        if let SubmitDisposition::Started { execution } = r.disposition {
            let _ = service.await_execution(execution).await?;
        }
    }
    let reused = service
        .submit(submit_req(conv_a, id, "fresh-after-eviction"))
        .await?;
    assert!(matches!(
        reused.disposition,
        SubmitDisposition::Started { .. }
    ));
    if let SubmitDisposition::Started { execution } = reused.disposition {
        let _ = service.await_execution(execution).await?;
    }
    assert_eq!(
        service.remove_pending(conv_b, pending_id).await?,
        RemovePendingOutcome::Removed
    );
    fixture.stop().await
}
#[path = "audit_remediations/ownership.rs"]
mod ownership;
