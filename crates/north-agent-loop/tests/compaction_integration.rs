//! End-to-end integration tests wiring a separate `ContextManagerContract`
//! provider extension beside `north-agent-loop` and `north-conversations`
//! (`C9-W01`, `C9-W13`, `C9-W14`, `C9-W16`, `C9-W20`, `C9-W25`, `C9-W30`).
#![cfg(feature = "native")]

mod support;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, PlanFn, budget_snap, storage_cfg, submit_req};
use norte_core::{CallId, Message, Part, Usage};
use north_agent_loop::{
    ContextStrategyKind, ContextTransition, InputId, LoopError, ReconciliationState,
    SubmitDisposition,
};
use north_conversations::{
    ConversationStore, ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId,
    SegmentId, Wait,
};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_extension_api::ExtensionId;
use std::time::Duration;
use support::{R, agents, host, inference, models};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn c9_w01_runs_without_context_manager() -> R {
    let fixture = host::Fixture::start(host::Options {
        agents: {
            let mut r = agents::Registry::new();
            r.add(agents::definition("alpha")?);
            r.with_default("alpha")?
        },
        models: {
            let mut c = models::Catalog::new();
            c.add("primary", "acme/edge", "family/model-a")?;
            c.with_default("primary")?
        },
        responses: vec![inference::Response::Text("ok without compaction".into())],
        scenario: "prompt=hello\n".into(),
        ..host::Options::default()
    })
    .await?;
    assert_eq!(fixture.inference.requests()?.len(), 1);
    fixture.stop().await
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "end-to-end witness for longitudinal idempotency, suffix continuity stripping, and usage"
)]
async fn c9_w13_w14_w16_w25_longitudinal_idempotency_continuity_and_usage() -> R {
    let mut comp_usage = Usage::default();
    comp_usage.input_tokens = Some(77);
    comp_usage.output_tokens = Some(13);
    let comp_usage_copy = comp_usage.clone();

    let ext_id = ExtensionId::new("example.compaction")?;
    let plan: PlanFn = Box::new(move |req| {
        if req.messages.len() < 3 {
            return Ok(None);
        }
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 2,
            replacement: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("[summary of old prefix]"),
                provenance: MessageProvenance::Extension {
                    extension: ext_id.clone(),
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
                evidence: MessageEvidence::default(),
            }],
            compaction_usage: Some(comp_usage_copy.clone()),
            strategy: ContextStrategyKind::Boundary,
            budget: budget_snap(),
        }))
    });

    let mut run_usage = Usage::default();
    run_usage.input_tokens = Some(200);
    run_usage.output_tokens = Some(50);
    let h = Harness::start(
        vec![inference::Response::TextWithUsage("done".into(), run_usage)],
        false,
        Some(plan),
    )
    .await?;

    let old_item = ItemId::generate();
    let old_input = InputId::generate();
    let suffix_item = ItemId::generate();
    let token = norte_core::ContinuityToken::new(
        norte_core::WireFamily::new("test.wire")?,
        norte_core::ContinuityScope::Any,
        1,
        b"suffix-continuity".to_vec(),
    );
    let mut suffix_text = norte_core::TextPart::new("turn after");
    suffix_text.continuity = Some(token);
    let suffix_msg = Message::new(norte_core::Role::User, vec![Part::Text(suffix_text)]);
    let conv = h.create_conv(vec![
        (
            old_item,
            Message::user("first original"),
            MessageProvenance::User,
        ),
        (
            ItemId::generate(),
            Message::assistant("first reply"),
            MessageProvenance::Model,
        ),
        (suffix_item, suffix_msg, MessageProvenance::User),
    ])?;

    let outcome = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "next turn"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(h.state.applied.lock().unwrap().len(), 1);
    assert_eq!(outcome.usage.compaction_total.input_tokens, Some(77));
    assert_eq!(outcome.usage.compaction_total.output_tokens, Some(13));
    assert_eq!(outcome.usage.total.input_tokens, Some(277));
    assert_eq!(outcome.usage.total.output_tokens, Some(63));
    // P1 #5: ContextCompacted observation event emitted.
    let obs = h
        .loop_svc()
        .observe(north_agent_loop::ObserveRequest {
            execution: outcome.execution,
            after: None,
            limit: 64,
        })
        .await?;
    assert!(obs.events.iter().any(|ev| matches!(
        &ev.event,
        north_agent_loop::ObservationEvent::ContextCompacted { covered_messages: 2, compaction_usage: Some(u), .. }
        if u.input_tokens == Some(77)
    )));

    // C9-W13: resubmitting old_item from predecessor segment reconciles as Historical.
    let receipt = h
        .loop_svc()
        .submit(submit_req(conv, old_input, old_item, "first original"))
        .await?;
    assert!(matches!(
        receipt.disposition,
        SubmitDisposition::Duplicate(ReconciliationState::Historical { .. })
    ));
    assert_eq!(h.inference.requests()?.len(), 1);

    // C9-W14: reusing old_item with different content fails with InputConflict.
    let err = h
        .loop_svc()
        .submit(submit_req(conv, InputId::generate(), old_item, "tampered"))
        .await
        .unwrap_err();
    assert!(matches!(err, LoopError::InputConflict));

    // C9-W16: persisted summary carries Extension provenance and no continuity proof.
    let conv_dir = h
        .root
        .extension_dir(&ExtensionId::new("north.conversations")?);
    let reader = JsonlStore::open(&conv_dir, storage_cfg()?)?;
    let wait = Wait::new(Duration::from_secs(5));
    let head = reader.head(conv, &wait)?.unwrap();
    let page = reader.read(
        north_conversations::ReadRequest {
            snapshot: head,
            after: None,
            limit: north_conversations::PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(
        page.entries[0].provenance,
        MessageProvenance::Extension {
            extension: ExtensionId::new("example.compaction")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    assert!(page.entries[0].evidence.continuity.is_none());
    // C9-W16: surviving suffix message had its opaque continuity token stripped.
    assert_eq!(page.entries[1].reference.item_id, suffix_item);
    assert!(page.entries[1].evidence.continuity.is_none());
    assert!(matches!(
        page.entries[1].message.parts.first(),
        Some(Part::Text(t)) if t.continuity.is_none()
    ));
    h.stop().await
}

#[tokio::test]
async fn c9_w20_w30_rejects_spoofed_replacement_and_continues_tools_after_compaction() -> R {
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
    let h_bad = Harness::start(vec![], false, Some(bad_plan)).await?;
    let conv_bad = h_bad.create_conv(vec![])?;
    let err = h_bad
        .loop_svc()
        .run(
            submit_req(conv_bad, InputId::generate(), ItemId::generate(), "hi"),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LoopError::InvalidHistory));
    assert_eq!(h_bad.state.rejected.lock().unwrap().len(), 1);
    h_bad.stop().await?;

    let ext_id = ExtensionId::new("example.compaction")?;
    let ok_plan: PlanFn = Box::new(move |req| {
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 2,
            replacement: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("[compacted]"),
                provenance: MessageProvenance::Extension {
                    extension: ext_id.clone(),
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
                evidence: MessageEvidence::default(),
            }],
            compaction_usage: None,
            strategy: ContextStrategyKind::Boundary,
            budget: budget_snap(),
        }))
    });
    let call_id = CallId::new();
    let h = Harness::start(
        vec![
            inference::Response::Native(
                vec![Part::ToolCall(norte_core::ToolCallPart {
                    call_id,
                    name: "echo".parse().unwrap(),
                    arguments: serde_json::from_str("{\"text\":\"after-compact\"}")?,
                    continuity: None,
                })],
                norte_core::FinishReason::ToolCalls,
            ),
            inference::Response::Text("tool completed after compact".into()),
        ],
        true,
        Some(ok_plan),
    )
    .await?;
    let conv = h.create_conv(vec![
        (
            ItemId::generate(),
            Message::user("old1"),
            MessageProvenance::User,
        ),
        (
            ItemId::generate(),
            Message::assistant("old2"),
            MessageProvenance::Model,
        ),
    ])?;
    let out = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "use tool"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(out.termination, north_agent_loop::RunTermination::Completed);
    assert_eq!(out.tool_calls, 1);
    h.stop().await
}
