//! Direct witnesses for preserved policy order & evidence (`C9-W12`) and
//! storage transition failure leaving prior history intact (`C9-W20`).
#![cfg(feature = "native")]

mod support;

use norte_core::{Message, Role};
use north_agent_loop::{ContextStrategyKind, ContextTransition, InputId, LoopError};
use north_conversations::{
    ConversationStore, ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId,
    PageLimit, ReadRequest, SegmentId, Wait,
};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_extension_api::ExtensionId;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, PlanFn, budget_snap, storage_cfg, submit_req};
use support::{R, inference};

#[tokio::test]
async fn c9_w12_preserves_developer_policy_messages_in_order_with_clean_evidence() -> R {
    let ext_id = ExtensionId::new("example.compaction")?;
    let plan: PlanFn = Box::new(move |req| {
        if req.messages.len() < 4 {
            return Ok(None);
        }
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 3,
            replacement: vec![
                NewMessage {
                    id: req.item_ids[0],
                    message: req.messages[0].clone(),
                    provenance: req.provenances[0].clone(),
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("[summary of non-policy turns]"),
                    provenance: MessageProvenance::Extension {
                        extension: ext_id.clone(),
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
    let h = Harness::start(
        vec![inference::Response::Text("ok with policy".into())],
        false,
        Some(plan),
    )
    .await?;
    let conv = h.create_conv(vec![
        (
            ItemId::generate(),
            Message::developer("Policy rule 1"),
            MessageProvenance::User,
        ),
        (
            ItemId::generate(),
            Message::user("old user"),
            MessageProvenance::User,
        ),
        (
            ItemId::generate(),
            Message::assistant("old reply"),
            MessageProvenance::Model,
        ),
    ])?;
    let out = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "latest"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(out.termination, north_agent_loop::RunTermination::Completed);
    let conv_dir = h
        .root
        .extension_dir(&ExtensionId::new("north.conversations")?);
    let reader = JsonlStore::open(&conv_dir, storage_cfg()?)?;
    let wait = Wait::new(Duration::from_secs(5));
    let head = reader.head(conv, &wait)?.ok_or("head missing")?;
    let page = reader.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries[0].message.role, Role::Developer);
    assert!(page.entries[0].evidence.continuity.is_none());
    assert!(page.entries[0].evidence.disclosures.iter().next().is_none());
    assert_eq!(
        page.entries[1].provenance,
        MessageProvenance::Extension {
            extension: ExtensionId::new("example.compaction")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    h.stop().await
}

#[tokio::test]
async fn c9_w20_storage_transition_failure_leaves_prior_segment_intact() -> R {
    let ext_id = ExtensionId::new("example.compaction")?;
    // Reuse the active root segment ID as `successor` to force a real storage
    // transition rejection in `JsonlStore`.
    let bad_storage_plan: PlanFn = Box::new(move |req| {
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: req.segment_id,
            covered_prefix_len: 1,
            replacement: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("[should fail commit]"),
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
    let h = Harness::start(vec![], false, Some(bad_storage_plan)).await?;
    let first_item = ItemId::generate();
    let conv = h.create_conv(vec![(
        first_item,
        Message::user("original intact"),
        MessageProvenance::User,
    )])?;
    let err = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "trigger"),
            CancellationToken::new(),
        )
        .await
        .err()
        .ok_or("expected storage transition error")?;
    assert!(
        matches!(err, LoopError::Storage(_)),
        "expected LoopError::Storage, got {err:?}"
    );
    assert_eq!(h.state.applied.lock().map_err(|_| "poison")?.len(), 0);
    assert_eq!(h.state.rejected.lock().map_err(|_| "poison")?.len(), 1);

    let conv_dir = h
        .root
        .extension_dir(&ExtensionId::new("north.conversations")?);
    let reader = JsonlStore::open(&conv_dir, storage_cfg()?)?;
    let wait = Wait::new(Duration::from_secs(5));
    let head = reader.head(conv, &wait)?.ok_or("head missing")?;
    assert_eq!(head.segment_id, SegmentId::root(conv));
    let page = reader.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries[0].reference.item_id, first_item);
    h.stop().await
}
