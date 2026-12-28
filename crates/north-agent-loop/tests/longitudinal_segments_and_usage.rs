//! Over-64-segment reconciliation and unaccounted compaction usage witnesses
//! (`H25`, `H26`).
#![cfg(feature = "native")]

mod support;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, submit_req};
use norte_core::{Message, Usage};
use north_agent_loop::{InputId, ReconciliationState, SubmitDisposition};
use north_conversations::{
    AppendMessages, ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, SegmentId,
    TransitionConversation, Wait,
};
use north_extension_api::ExtensionId;
use std::time::Duration;
use support::{R, inference};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn h25_over_64_consecutive_segments_admits_and_reconciles_segment_0_item() -> R {
    let h = Harness::start(
        vec![inference::Response::Text("after 70 segments".into())],
        false,
        None,
    )
    .await?;

    let seg0_item = ItemId::generate();
    let conv = h.create_conv(vec![(
        seg0_item,
        Message::user("very old message in segment 0"),
        MessageProvenance::User,
    )])?;

    // Perform 70 consecutive transitions (> legacy 64-segment cap!).
    let store = h.store();
    let wait = Wait::new(Duration::from_secs(10));
    let comp_ext = ExtensionId::new("north.compaction")?;
    let mut writer = store.acquire_writer(conv, &wait)?.ok_or("writer")?;
    for seg_num in 1..=70_usize {
        let head = store.head(conv, &wait)?.ok_or("head")?;
        store.transition(
            &mut writer,
            TransitionConversation {
                operation_id: OperationId::generate(),
                expected: head.version.content_revision,
                successor: SegmentId::generate(),
                messages: vec![NewMessage {
                    id: ItemId::generate(),
                    message: Message::user(format!("summary-{seg_num}")),
                    provenance: MessageProvenance::Extension {
                        extension: comp_ext.clone(),
                        visibility: north_conversations::ExtensionVisibility::Internal,
                    },
                    evidence: MessageEvidence::default(),
                }],
            },
            &wait,
        )?;
        let post = store.head(conv, &wait)?.ok_or("post head")?;
        store.append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: post.version.content_revision,
                messages: vec![NewMessage {
                    id: ItemId::generate(),
                    message: Message::assistant(format!("reply-{seg_num}")),
                    provenance: MessageProvenance::Model,
                    evidence: MessageEvidence::default(),
                }],
            },
            &wait,
        )?;
    }
    store.release_writer(writer)?;

    let out = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "turn 71"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(out.termination, north_agent_loop::RunTermination::Completed);

    let receipt = h
        .loop_svc()
        .submit(submit_req(
            conv,
            InputId::generate(),
            seg0_item,
            "very old message in segment 0",
        ))
        .await?;
    assert!(matches!(
        receipt.disposition,
        SubmitDisposition::Duplicate(ReconciliationState::Historical { .. })
    ));
    h.stop().await
}

#[tokio::test]
async fn h26_drains_unaccounted_compaction_usage_and_cache_tokens() -> R {
    let mut main_usage = Usage::default();
    main_usage.input_tokens = Some(500);
    main_usage.output_tokens = Some(80);
    main_usage.cache_read_tokens = Some(400);
    main_usage.cache_write_tokens = Some(100);

    let h = Harness::start(
        vec![inference::Response::TextWithUsage("ok".into(), main_usage)],
        false,
        None,
    )
    .await?;

    let mut discarded = Usage::default();
    discarded.input_tokens = Some(60);
    discarded.output_tokens = Some(15);
    *h.state.unaccounted.lock().unwrap() = Some(discarded);

    let conv = h.create_conv(vec![])?;
    let out = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "hello"),
            CancellationToken::new(),
        )
        .await?;

    assert_eq!(out.usage.compaction_total.input_tokens, Some(60));
    assert_eq!(out.usage.compaction_total.output_tokens, Some(15));
    assert_eq!(out.usage.total.input_tokens, Some(560));
    assert_eq!(out.usage.total.output_tokens, Some(95));
    assert_eq!(out.usage.total.cache_read_tokens, Some(400));
    assert_eq!(out.usage.total.cache_write_tokens, Some(100));
    h.stop().await
}
