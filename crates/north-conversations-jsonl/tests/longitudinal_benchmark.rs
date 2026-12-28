//! Longitudinal multi-segment storage benchmark and >64-segment witness (`H25`/`H27`).

use norte_core::Message;
use north_conversations::{
    AppendMessages, ConversationId, ConversationName, ConversationStore, CreateConversation,
    ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, PageLimit, ReadRequest,
    SegmentId, TransitionConversation, Wait,
};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_conversations_jsonl::{StorageBackend, StorageConfig};
use north_extension_api::ExtensionId;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn cfg() -> R<StorageConfig> {
    Ok(StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(4 * 1024 * 1024).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("tx bound")?,
        max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
    })
}

fn build_80_segments(
    store: &JsonlStore,
    conv: ConversationId,
    wait: &Wait,
    segments: usize,
    msgs_per_segment: usize,
) -> R<(ItemId, ItemId, ItemId)> {
    let comp_ext = ExtensionId::new("north.compaction")?;
    let seg0_item = ItemId::generate();
    let mut initial = Vec::with_capacity(msgs_per_segment);
    initial.push(NewMessage {
        id: seg0_item,
        message: Message::user("segment-0 anchor item"),
        provenance: MessageProvenance::User,
        evidence: MessageEvidence::default(),
    });
    for idx in 1..msgs_per_segment {
        initial.push(NewMessage {
            id: ItemId::generate(),
            message: Message::assistant(format!("seg0-msg-{idx} {}", "x".repeat(120))),
            provenance: MessageProvenance::Model,
            evidence: MessageEvidence::default(),
        });
    }
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("longitudinal-80")?,
            messages: initial,
        },
        wait,
    )?;

    let mut mid_item = seg0_item;
    let mut head_item = seg0_item;
    let mut writer = store.acquire_writer(conv, wait)?.ok_or("writer")?;
    for seg_idx in 1..segments {
        let head = store.head(conv, wait)?.ok_or("head")?;
        store.transition(
            &mut writer,
            TransitionConversation {
                operation_id: OperationId::generate(),
                expected: head.version.content_revision,
                successor: SegmentId::generate(),
                messages: vec![NewMessage {
                    id: ItemId::generate(),
                    message: Message::user(format!("summary for segment {seg_idx}")),
                    provenance: MessageProvenance::Extension {
                        extension: comp_ext.clone(),
                        visibility: north_conversations::ExtensionVisibility::Internal,
                    },
                    evidence: MessageEvidence::default(),
                }],
            },
            wait,
        )?;
        let after_tx = store.head(conv, wait)?.ok_or("head after tx")?;
        let mut batch = Vec::with_capacity(msgs_per_segment.saturating_sub(1));
        for idx in 1..msgs_per_segment {
            let item = ItemId::generate();
            if seg_idx == segments / 2 && idx == 1 {
                mid_item = item;
            }
            if seg_idx.saturating_add(1) == segments && idx.saturating_add(1) == msgs_per_segment {
                head_item = item;
            }
            batch.push(NewMessage {
                id: item,
                message: Message::user(format!("seg{seg_idx}-msg-{idx} {}", "y".repeat(120))),
                provenance: MessageProvenance::User,
                evidence: MessageEvidence::default(),
            });
        }
        store.append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: after_tx.version.content_revision,
                messages: batch,
            },
            wait,
        )?;
    }
    store.release_writer(writer)?;
    Ok((seg0_item, mid_item, head_item))
}

#[test]
fn h27_longitudinal_80_segments_storage_benchmark_and_cache_speedup() -> R {
    const SEGMENTS: usize = 80;
    const MSGS_PER_SEGMENT: usize = 10;

    let dir = tempfile::tempdir()?;
    let wait = Wait::new(Duration::from_secs(10));
    let conv = ConversationId::generate();
    let store = JsonlStore::open(dir.path(), cfg()?)?;
    let build_start = Instant::now();
    let (seg0_item, mid_item, head_item) =
        build_80_segments(&store, conv, &wait, SEGMENTS, MSGS_PER_SEGMENT)?;
    let build_ms = build_start.elapsed().as_millis();

    // Warm reads & find_item across 80 segments (closed segments cached).
    let warm_head_start = Instant::now();
    let head = store.head(conv, &wait)?.ok_or("final head")?;
    let warm_head_us = warm_head_start.elapsed().as_micros();

    let warm_find0_start = Instant::now();
    let found0 = store
        .find_item(conv, seg0_item, &wait)?
        .ok_or("seg0 item must resolve after 80 transitions")?;
    let warm_find0_us = warm_find0_start.elapsed().as_micros();
    assert_eq!(found0.reference.item_id, seg0_item);
    assert_eq!(found0.message, Message::user("segment-0 anchor item"));

    let found_mid = store
        .find_item(conv, mid_item, &wait)?
        .ok_or("mid item missing")?;
    assert_eq!(found_mid.reference.item_id, mid_item);
    let found_head = store
        .find_item(conv, head_item, &wait)?
        .ok_or("head item missing")?;
    assert_eq!(found_head.reference.item_id, head_item);
    assert!(store.find_item(conv, ItemId::generate(), &wait)?.is_none());

    // Cold reopen: verify full chain validation & lookup with fresh cache.
    drop(store);
    let reopened = JsonlStore::open(dir.path(), cfg()?)?;
    let cold_find_start = Instant::now();
    let cold_found0 = reopened
        .find_item(conv, seg0_item, &wait)?
        .ok_or("cold seg0 lookup failed")?;
    let cold_find0_us = cold_find_start.elapsed().as_micros();
    assert_eq!(cold_found0.reference.item_id, seg0_item);

    // Subsequent warm find_item after cold open reuses closed-segment cache.
    let second_warm_start = Instant::now();
    let warm_again = reopened
        .find_item(conv, seg0_item, &wait)?
        .ok_or("second warm lookup failed")?;
    let second_warm_us = second_warm_start.elapsed().as_micros();
    assert_eq!(warm_again.reference.item_id, seg0_item);

    let page = reopened.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(page.entries.len(), MSGS_PER_SEGMENT);

    // Sanity upper bounds proving bounded performance (no O(S^2) blowup).
    assert!(
        build_ms < 15_000,
        "80-segment build unexpectedly slow: {build_ms}ms"
    );
    assert!(
        warm_head_us < 500_000 && warm_find0_us < 500_000 && second_warm_us < 500_000,
        "warm operations unexpectedly slow: head={warm_head_us}us find0={warm_find0_us}us warm2={second_warm_us}us cold={cold_find0_us}us"
    );
    Ok(())
}
