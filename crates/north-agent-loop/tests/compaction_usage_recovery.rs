//! Regression witnesses for independent C.9 consolidation audit findings
//! (`P1-1` stale post-compaction suffix usage, `P2-2` rejected transition
//! unaccounted usage draining).
#![cfg(feature = "native")]

mod support;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, PlanFn, budget_snap, submit_req};
use norte_core::{
    FinishReason, GenerationId, Message, MessageOrigin, MessageStatus, ModelId, ModelRef,
    ProviderId, Usage,
};
use north_agent_loop::{
    ContextStrategyKind, ContextTransition, InputId, LoopError, ObserveRequest, SubmitDisposition,
};
use north_conversations::{
    ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, SegmentId,
    TransitionConversation, Wait,
};
use north_extension_api::ExtensionId;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{R, inference};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn p1_1_post_compaction_ignores_stale_suffix_usage_until_new_turn_commits() -> R {
    let seen_usages: Arc<Mutex<Vec<Option<u64>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_usages);
    let plan: PlanFn = Box::new(move |req| {
        seen_clone
            .lock()
            .unwrap()
            .push(req.last_usage.as_ref().and_then(|u| u.input_tokens));
        Ok(None)
    });
    let mut fresh_usage = Usage::default();
    fresh_usage.input_tokens = Some(320);
    fresh_usage.output_tokens = Some(40);
    let h = Harness::start(
        vec![
            inference::Response::TextWithUsage("first new reply".into(), fresh_usage),
            inference::Response::Text("second new reply".into()),
        ],
        false,
        Some(plan),
    )
    .await?;

    let conv = h.create_conv(vec![(
        ItemId::generate(),
        Message::user("old prompt"),
        MessageProvenance::User,
    )])?;
    let store = h.store();
    let wait = Wait::new(Duration::from_secs(5));
    let head = store.head(conv, &wait)?.ok_or("head")?;
    let mut stale_usage = Usage::default();
    stale_usage.input_tokens = Some(99_999);
    let mut stale_suffix = Message::assistant("surviving suffix reply");
    stale_suffix.origin = Some(MessageOrigin::new(
        ModelRef::new(
            ProviderId::new("acme/edge")?,
            ModelId::new("family/model-a")?,
        ),
        GenerationId::new(),
        FinishReason::Stop,
        stale_usage,
        MessageStatus::Complete,
    ));
    let mut writer = store.acquire_writer(conv, &wait)?.ok_or("writer")?;
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: head.version.content_revision,
            successor: SegmentId::generate(),
            messages: vec![
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("[compacted summary]"),
                    provenance: MessageProvenance::Extension {
                        extension: ExtensionId::new("north.compaction")?,
                        visibility: north_conversations::ExtensionVisibility::Internal,
                    },
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: stale_suffix,
                    provenance: MessageProvenance::Model,
                    evidence: MessageEvidence::default(),
                },
            ],
        },
        &wait,
    )?;
    store.release_writer(writer)?;

    // Turn 1 after compaction MUST ignore stale 99_999 usage from surviving suffix.
    let o1 = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "turn 1"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(o1.termination, north_agent_loop::RunTermination::Completed);

    // Turn 2 after the fresh assistant reply commits on the compacted segment MUST
    // observe the new segment's usage (320).
    let seen_clone2 = Arc::clone(&seen_usages);
    *h.state.plan.lock().unwrap() = Some(Box::new(move |req| {
        seen_clone2
            .lock()
            .unwrap()
            .push(req.last_usage.as_ref().and_then(|u| u.input_tokens));
        Ok(None)
    }));
    let o2 = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "turn 2"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(o2.termination, north_agent_loop::RunTermination::Completed);
    assert_eq!(*seen_usages.lock().unwrap(), vec![None, Some(320)]);
    h.stop().await
}

#[tokio::test]
async fn p2_2_rejected_transition_drains_compaction_usage_into_failing_execution() -> R {
    let bad_plan: PlanFn = Box::new(|req| {
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 1,
            replacement: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("spoofed"),
                provenance: MessageProvenance::User,
                evidence: MessageEvidence::default(),
            }],
            compaction_usage: None,
            strategy: ContextStrategyKind::Boundary,
            budget: budget_snap(),
        }))
    });
    let h = Harness::start(vec![], false, Some(bad_plan)).await?;
    let mut billable = Usage::default();
    billable.input_tokens = Some(88);
    billable.output_tokens = Some(14);
    *h.state.rejected_usage.lock().unwrap() = Some(billable);

    let conv = h.create_conv(vec![])?;
    let receipt = h
        .loop_svc()
        .submit(submit_req(
            conv,
            InputId::generate(),
            ItemId::generate(),
            "trigger reject",
        ))
        .await?;
    let SubmitDisposition::Started { execution } = receipt.disposition else {
        return Err("expected Started".into());
    };
    let err = h.loop_svc().await_execution(execution).await.unwrap_err();
    assert!(matches!(err, LoopError::InvalidHistory));
    let page = h
        .loop_svc()
        .observe(ObserveRequest {
            execution,
            after: None,
            limit: 32,
        })
        .await?;
    assert_eq!(page.usage.compaction_total.input_tokens, Some(88));
    assert_eq!(page.usage.compaction_total.output_tokens, Some(14));
    assert_eq!(page.usage.total.input_tokens, Some(88));
    assert!(h.state.unaccounted.lock().unwrap().is_none());
    h.stop().await
}
