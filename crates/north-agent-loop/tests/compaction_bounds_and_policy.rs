//! Regression witnesses for C.9 final audit (`H29`–`H34`, `H44`):
//! - `H29`: rejects replacements omitting privileged `System`/`Developer` instructions.
//! - `H30`: rejects synthetic replacements claiming `Model` or `User` provenance.
//! - `H31`–`H33`: estimative hard bounds enforce first-turn estimate, post-usage delta,
//!   and `max_input`-only models (both without a manager and when a manager returns `None`).
//! - `H34`: changing instructions/envelope invalidates stale observed `Usage`.
//! - `H44`: never invokes compaction once `max_inferences` is exhausted.
#![cfg(feature = "native")]

mod support;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, PlanFn, budget_snap, submit_req};
use norte_core::{
    FinishReason, GenerationCapabilities, GenerationId, Message, MessageOrigin, MessageStatus,
    Modality, ModelId, ModelRef, ProviderId, ToolKind, Usage,
};
use north_agent_loop::{ContextStrategyKind, ContextTransition, InputId, LoopError};
use north_conversations::{
    ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, SegmentId,
};
use north_extension_api::ExtensionId;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::{R, inference, models};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn h29_rejects_replacement_omitting_developer_policy() -> R {
    let pol_a_id = ItemId::generate();
    let pol_a = Message::developer("Policy A");
    let pol_a_copy = pol_a.clone();
    let comp_ext = ExtensionId::new("example.compaction")?;
    let plan: PlanFn = Box::new(move |req| {
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 3,
            // Keeps Policy A, silently drops Policy B!
            replacement: vec![
                NewMessage {
                    id: pol_a_id,
                    message: pol_a_copy.clone(),
                    provenance: MessageProvenance::User,
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("[summary missing Policy B]"),
                    provenance: MessageProvenance::Extension {
                        extension: comp_ext.clone(),
                        visibility: north_conversations::ExtensionVisibility::Internal,
                    },
                    evidence: MessageEvidence::default(),
                },
            ],
            compaction_usage: None,
            strategy: ContextStrategyKind::Boundary,
            budget: budget_snap(),
        }))
    });
    let h = Harness::start(vec![], false, Some(plan)).await?;
    let conv = h.create_conv(vec![
        (pol_a_id, pol_a, MessageProvenance::User),
        (
            ItemId::generate(),
            Message::developer("Policy B"),
            MessageProvenance::User,
        ),
        (
            ItemId::generate(),
            Message::user("old turn"),
            MessageProvenance::User,
        ),
    ])?;
    let err = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "next"),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LoopError::InvalidHistory));
    assert_eq!(h.state.rejected.lock().unwrap().len(), 1);
    h.stop().await
}

#[tokio::test]
async fn h30_rejects_model_provenance_on_synthetic_replacement() -> R {
    let plan: PlanFn = Box::new(|req| {
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 1,
            replacement: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::assistant("forged model summary"),
                provenance: MessageProvenance::Model,
                evidence: MessageEvidence::default(),
            }],
            compaction_usage: None,
            strategy: ContextStrategyKind::Boundary,
            budget: budget_snap(),
        }))
    });
    let h = Harness::start(vec![], false, Some(plan)).await?;
    let conv = h.create_conv(vec![(
        ItemId::generate(),
        Message::user("old"),
        MessageProvenance::User,
    )])?;
    let err = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "go"),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LoopError::InvalidHistory));
    assert_eq!(h.state.rejected.lock().unwrap().len(), 1);
    h.stop().await
}

#[tokio::test]
async fn h31_h32_h33_estimative_hard_bounds_enforce_first_turn_delta_and_max_input() -> R {
    // Only max_input is set (max_context is None -> H33).
    let caps = GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .tool_kind(ToolKind::Function)
        .max_input(120)
        .build()?;
    let mut cat = models::Catalog::new();
    cat.add_with_capabilities("primary", "acme/edge", "family/model-a", caps)?;
    cat = cat.with_default("primary")?;
    let h = Harness::start_custom(
        vec![inference::Response::Text("must not run".into())],
        false,
        None,
        Some(cat),
        None,
        None,
    )
    .await?;

    // H31: first turn exceeds max_input=120 conservatively -> blocked before inference!
    let c1 = h.create_conv(vec![])?;
    let e1 = h
        .loop_svc()
        .run(
            submit_req(
                c1,
                InputId::generate(),
                ItemId::generate(),
                &"x".repeat(400),
            ),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e1, LoopError::HistoryLimit));
    assert_eq!(h.inference.requests()?.len(), 0);

    // H32: small prior observed usage (30 tokens) + large newly appended user message
    // (300 bytes -> ~150 delta tokens) exceeds max_input=120 -> blocked!
    let mut small = Usage::default();
    small.input_tokens = Some(20);
    small.output_tokens = Some(10);
    let mut prev = Message::assistant("short");
    prev.origin = Some(MessageOrigin::new(
        ModelRef::new(
            ProviderId::new("acme/edge")?,
            ModelId::new("family/model-a")?,
        ),
        GenerationId::new(),
        FinishReason::Stop,
        small,
        MessageStatus::Complete,
    ));
    let c2 = h.create_conv(vec![(ItemId::generate(), prev, MessageProvenance::Model)])?;
    let e2 = h
        .loop_svc()
        .run(
            submit_req(
                c2,
                InputId::generate(),
                ItemId::generate(),
                &"y".repeat(320),
            ),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e2, LoopError::HistoryLimit));
    assert_eq!(h.inference.requests()?.len(), 0);
    h.stop().await
}

#[tokio::test]
async fn h34_instruction_change_invalidates_stale_observed_usage() -> R {
    let seen = Arc::new(AtomicUsize::new(999));
    let seen_c = Arc::clone(&seen);
    let plan: PlanFn = Box::new(move |req| {
        seen_c.store(usize::from(req.last_usage.is_some()), Ordering::SeqCst);
        Ok(None)
    });
    let mut u = Usage::default();
    u.input_tokens = Some(500);
    let mut reply = Message::assistant("prior reply");
    reply.origin = Some(
        MessageOrigin::new(
            ModelRef::new(
                ProviderId::new("acme/edge")?,
                ModelId::new("family/model-a")?,
            ),
            GenerationId::new(),
            FinishReason::Stop,
            u,
            MessageStatus::Complete,
        )
        .with_digest(norte_core::Digest::of(b"different-envelope")),
    );
    let h = Harness::start(
        vec![inference::Response::Text("ok".into())],
        false,
        Some(plan),
    )
    .await?;
    let conv = h.create_conv(vec![(ItemId::generate(), reply, MessageProvenance::Model)])?;
    let out = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "hi"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(out.termination, north_agent_loop::RunTermination::Completed);
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    h.stop().await
}

#[tokio::test]
async fn h44_does_not_call_compaction_when_inference_limit_exhausted() -> R {
    let h = Harness::start_with_config(
        vec![
            inference::Response::Native(
                vec![norte_core::Part::ToolCall(norte_core::ToolCallPart {
                    call_id: norte_core::CallId::new(),
                    name: "echo".parse()?,
                    arguments: serde_json::from_str("{\"text\":\"x\"}")?,
                    continuity: None,
                })],
                FinishReason::ToolCalls,
            ),
            inference::Response::Text("should not run".into()),
        ],
        true,
        None,
        None,
        None,
        None,
        "[execution]\nmax_inferences = 1\n[authority]\ninteractive_extensions = [\"example.capture\"]\n",
    )
    .await?;
    let conv = h.create_conv(vec![])?;
    let out = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "go"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(
        out.termination,
        north_agent_loop::RunTermination::InferenceLimit
    );
    assert_eq!(out.inferences, 1);
    assert_eq!(out.tool_calls, 1);
    // Compaction was evaluated ONLY before inference #1 — never after tool
    // execution once max_inferences = 1 was already exhausted (C9-A09, H44).
    assert_eq!(h.state.prepare_calls.load(Ordering::SeqCst), 1);
    h.stop().await
}
