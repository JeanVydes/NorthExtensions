//! Closed-segment cache integrity witness (`H42`, `C9-A08`): tampering with an
//! immutable closed JSONL segment while preserving EXACT file length and mtime
//! MUST be detected and rejected as corruption rather than served from cache.

use norte_core::Message;
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId,
    MessageEvidence, MessageProvenance, NewMessage, OperationId, SegmentId, StoreError,
    TransitionConversation, Wait,
};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_conversations_jsonl::{StorageBackend, StorageConfig};
use north_extension_api::ExtensionId;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn cfg() -> R<StorageConfig> {
    Ok(StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(4 * 1024 * 1024).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("tx bound")?,
        max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
    })
}

#[test]
fn h42_same_length_same_mtime_corruption_invalidates_closed_cache() -> R {
    let dir = tempfile::tempdir()?;
    let wait = Wait::new(Duration::from_secs(5));
    let conv = ConversationId::generate();
    let root_seg = SegmentId::root(conv);
    let anchor = ItemId::generate();
    let store = JsonlStore::open(dir.path(), cfg()?)?;
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("cache-integrity")?,
            messages: vec![NewMessage {
                id: anchor,
                message: Message::user("immutable payload AAAAAAAA"),
                provenance: MessageProvenance::User,
                evidence: MessageEvidence::default(),
            }],
        },
        &wait,
    )?;
    let head = store.head(conv, &wait)?.ok_or("head")?;
    let mut writer = store.acquire_writer(conv, &wait)?.ok_or("writer")?;
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: head.version.content_revision,
            successor: SegmentId::generate(),
            messages: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("summary"),
                provenance: MessageProvenance::Extension {
                    extension: ExtensionId::new("north.compaction")?,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
                evidence: MessageEvidence::default(),
            }],
        },
        &wait,
    )?;
    store.release_writer(writer)?;

    // Warm the ClosedSegmentCache for the closed root segment.
    assert!(store.find_item(conv, anchor, &wait)?.is_some());

    // Tamper 1 byte in place (exact same length) AND restore exact original mtime.
    let seg_path = dir
        .path()
        .join("data")
        .join(conv.to_string())
        .join(format!("{root_seg}.jsonl"));
    let orig_meta = std::fs::metadata(&seg_path)?;
    let orig_mtime = orig_meta.modified()?;
    let mut bytes = std::fs::read(&seg_path)?;
    let needle = b"AAAAAAAA";
    let pos = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .ok_or("anchor text not found")?;
    if let Some(byte) = bytes.get_mut(pos) {
        *byte = b'B';
    }
    assert_eq!(bytes.len(), usize::try_from(orig_meta.len())?);
    std::fs::write(&seg_path, &bytes)?;
    let file = std::fs::OpenOptions::new().write(true).open(&seg_path)?;
    file.set_modified(orig_mtime)?;
    drop(file);

    let after_meta = std::fs::metadata(&seg_path)?;
    assert_eq!(after_meta.len(), orig_meta.len());
    assert_eq!(after_meta.modified()?, orig_mtime);

    // Next lookup MUST detect the content digest mismatch, evict cache, re-scan,
    // and return StoreError::Corrupt instead of serving stale cached metadata!
    let err = store.find_item(conv, anchor, &wait).unwrap_err();
    assert!(matches!(err, StoreError::Corrupt(_)), "got {err:?}");
    Ok(())
}
