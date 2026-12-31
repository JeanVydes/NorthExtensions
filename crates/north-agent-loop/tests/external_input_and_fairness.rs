//! C.7 consumer-scoped authentic external input, cross-conversation fairness
//! (AL-06), duplicate input reconciliation (AL-07), and pending queue bounds.
#![cfg(feature = "native")]

mod support;

use norte_core::{Message, Role};
use north_agent_loop::{
    DeliveryPolicy, ExternalInputRequest, InputId, LoopError, ReconciliationState,
    RemovePendingOutcome, RunTermination, SubmitDisposition, SubmitRequest, WakePolicy,
};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId,
    MessageProvenance, OperationId, PageLimit, ReadRequest, Wait,
};
use north_extension_api::ExtensionId;
use std::sync::Arc;
use std::time::Duration;
use support::{R, agents, host, inference, models};

async fn start_fixture(
    loop_config: Option<String>,
    responses: Vec<inference::Response>,
) -> R<(host::Fixture, ConversationId, ConversationId)> {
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
    let conv_a = ConversationId::generate();
    let conv_b = ConversationId::generate();
    for (id, label) in [(conv_a, "conv-a"), (conv_b, "conv-b")] {
        fixture.read_store()?.create(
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
#[allow(
    clippy::too_many_lines,
    reason = "verifies authenticated external provenance and isolation end-to-end"
)]
async fn external_input_stamps_host_authenticated_provenance_and_isolates_ownership() -> R {
    let gate = Arc::new(inference::Gate::default());
    let (fixture, conv, _) = start_fixture(
        Some(
            "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n[[authority.external_inputs]]\nextension = \"example.loop-consumer\"\nall_conversations = true\n"
                .to_owned(),
        ),
        vec![
            inference::Response::Gate(Arc::clone(&gate)),
            inference::Response::Text("acknowledged".to_owned()),
        ],
    )
    .await?;
    let service = fixture.take_service()?;
    let consumer_dir = fixture
        .root
        .extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let external = support::consumer::take_external(&consumer_dir)?;

    let ext_id = InputId::generate();
    let receipt = external
        .deliver(ExternalInputRequest {
            conversation: conv,
            agent: None,
            input: ext_id,
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user("background notification"),
            delivery: DeliveryPolicy::Steer,
            wake: WakePolicy::WakeIfIdle,
        })
        .await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    // Queue a second external input; interactive User caller must NOT be able
    // to remove an extension-owned pending input, while the owning extension can.
    let queued_ext_id = InputId::generate();
    let queued = external
        .deliver(ExternalInputRequest {
            conversation: conv,
            agent: None,
            input: queued_ext_id,
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user("extension-owned pending"),
            delivery: DeliveryPolicy::Enqueue,
            wake: WakePolicy::None,
        })
        .await?;
    assert!(matches!(
        queued.disposition,
        SubmitDisposition::Queued { .. }
    ));
    assert_eq!(
        service.remove_pending(conv, queued_ext_id).await?,
        RemovePendingOutcome::NotFound
    );
    assert_eq!(
        external.remove_pending(conv, queued_ext_id).await?,
        RemovePendingOutcome::Removed
    );

    // Deliver a steered external input that gets committed inside the run.
    let steered_ext = external
        .deliver(ExternalInputRequest {
            conversation: conv,
            agent: None,
            input: InputId::generate(),
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user("second notification"),
            delivery: DeliveryPolicy::Steer,
            wake: WakePolicy::WakeIfIdle,
        })
        .await?;
    assert_eq!(
        steered_ext.disposition,
        SubmitDisposition::Steered { active: execution }
    );

    gate.release.notify_one();
    let outcome = service.await_execution(execution).await?;
    assert_eq!(outcome.termination, RunTermination::Completed);

    // Verify stored JSONL preserves native Role::User AND host-authenticated
    // MessageProvenance::Extension { extension: "example.loop-consumer", visibility: north_conversations::ExtensionVisibility::Internal }.
    let store = fixture.read_store()?;
    let snap = store
        .head(conv, &Wait::new(Duration::from_secs(5)))?
        .ok_or("missing head")?;
    let entries = store
        .read(
            ReadRequest {
                snapshot: snap,
                after: None,
                limit: PageLimit::new(64)?,
            },
            &Wait::new(Duration::from_secs(5)),
        )?
        .entries;
    let expected_prov = MessageProvenance::Extension {
        extension: ExtensionId::new("example.loop-consumer")?,
        visibility: north_conversations::ExtensionVisibility::Internal,
    };
    let ext_entries: Vec<_> = entries
        .iter()
        .filter(|e| e.provenance == expected_prov)
        .collect();
    assert_eq!(ext_entries.len(), 2);
    assert!(ext_entries.iter().all(|e| e.message.role == Role::User));
    fixture.stop().await
}

#[tokio::test]
async fn queued_work_on_busy_conversation_never_starves_independent_conversation() -> R {
    let gate = Arc::new(inference::Gate::default());
    let (fixture, conv_a, conv_b) = start_fixture(
        Some(
            "[execution]\nmax_concurrent_runs = 2\n[queue]\nmax_pending_per_conversation = 3\nmax_total_pending = 6\n"
                .to_owned(),
        ),
        vec![
            inference::Response::Gate(Arc::clone(&gate)),
            inference::Response::Text("b-fast-reply".to_owned()),
            inference::Response::Text("a-queued-1".to_owned()),
            inference::Response::Text("a-queued-2".to_owned()),
            inference::Response::Text("a-queued-3".to_owned()),
        ],
    )
    .await?;
    let service = fixture.take_service()?;

    let a_start = service
        .submit(SubmitRequest {
            conversation: conv_a,
            agent: None,
            model_override: None,
            reasoning_override: None,
            input: InputId::generate(),
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user("a-0"),
            delivery: DeliveryPolicy::Submit,
            wake: WakePolicy::WakeIfIdle,
        })
        .await?;
    let SubmitDisposition::Started { execution: a_exec } = a_start.disposition else {
        return Err("expected a Started".into());
    };
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified()).await?;

    // Fill conv_a's pending queue to its bound (3); 4th must reject cleanly
    // without holding any global execution permit.
    for idx in 1..=3 {
        let receipt = service
            .submit(SubmitRequest {
                conversation: conv_a,
                agent: None,
                model_override: None,
                reasoning_override: None,
                input: InputId::generate(),
                operation: OperationId::generate(),
                item: ItemId::generate(),
                message: Message::user(format!("a-{idx}")),
                delivery: DeliveryPolicy::Enqueue,
                wake: WakePolicy::WakeIfIdle,
            })
            .await?;
        assert!(matches!(
            receipt.disposition,
            SubmitDisposition::Queued { .. }
        ));
    }
    let overflow = service
        .submit(SubmitRequest {
            conversation: conv_a,
            agent: None,
            model_override: None,
            reasoning_override: None,
            input: InputId::generate(),
            operation: OperationId::generate(),
            item: ItemId::generate(),
            message: Message::user("a-overflow"),
            delivery: DeliveryPolicy::Enqueue,
            wake: WakePolicy::WakeIfIdle,
        })
        .await;
    assert!(matches!(overflow, Err(LoopError::PendingQueueFull)));

    // Independent conv_b must STILL acquire the second global permit immediately!
    let b_input = InputId::generate();
    let b_req = SubmitRequest {
        conversation: conv_b,
        agent: None,
        model_override: None,
        reasoning_override: None,
        input: b_input,
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user("b-now"),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    };
    let b_receipt = service.submit(b_req.clone()).await?;
    let SubmitDisposition::Started { execution: b_exec } = b_receipt.disposition else {
        return Err("conv_b must not be starved by conv_a pending queue".into());
    };
    let b_done = service.await_execution(b_exec).await?;
    assert_eq!(b_done.termination, RunTermination::Completed);

    // Duplicate submission of b_input reconciles cleanly without re-executing!
    let dup = service.submit(b_req).await?;
    assert!(matches!(
        dup.disposition,
        SubmitDisposition::Duplicate(ReconciliationState::Committed {
            outcome: Some(ref o),
            ..
        }) if o.execution == b_exec
    ));

    gate.release.notify_one();
    let a_done = service.await_execution(a_exec).await?;
    assert_eq!(a_done.termination, RunTermination::Completed);
    fixture.stop().await
}
