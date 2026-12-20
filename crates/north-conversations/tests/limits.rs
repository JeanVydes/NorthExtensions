//! Uniform resource-limit boundaries through the public storage API.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, name, read_all, user, wait};
use north_conversations::storage::jsonl::JsonlStore;
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationStore, NewMessage, OperationId,
    RenameConversation, ResourceLimit, SegmentId, StoreError, TransitionConversation,
};
use north_conversations::{StorageBackend, StorageConfig};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;

fn store_with(
    dir: &Path,
    max_record_bytes: usize,
    max_transaction_bytes: usize,
    max_segment_records: u64,
) -> Check<JsonlStore> {
    let config = StorageConfig {
        backend: StorageBackend::Jsonl,
        max_record_bytes: NonZeroUsize::new(max_record_bytes).ok_or("record bound")?,
        max_transaction_bytes: NonZeroUsize::new(max_transaction_bytes)
            .ok_or("transaction bound")?,
        max_segment_records: NonZeroU64::new(max_segment_records).ok_or("segment bound")?,
    };
    Ok(JsonlStore::open(dir, config)?)
}

fn small_segment_store(dir: &tempfile::TempDir) -> Check<JsonlStore> {
    store_with(&dir.path().join("plugin"), 67_108_864, 134_217_728, 16)
}

#[test]
fn create_over_segment_capacity_is_rejected_without_publishing() -> Check {
    let dir = tempfile::tempdir()?;
    let store = small_segment_store(&dir)?;
    let conversation = ConversationId::generate();
    // 13 messages + metadata + commit = 15 records, leaving no room for
    // the two records a future transition needs within 16.
    let messages: Vec<NewMessage> = (0..13).map(|i| user(&format!("m{i}"))).collect();
    let error = store
        .create(
            north_conversations::CreateConversation {
                id: conversation,
                operation_id: OperationId::generate(),
                name: name("too-many")?,
                messages,
            },
            &wait(),
        )
        .expect_err("over capacity create");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::SegmentRecords)
    ));
    assert!(store.get(conversation, &wait())?.is_none());
    Ok(())
}

#[test]
fn append_and_rename_preserve_transition_capacity_then_transition_works() -> Check {
    let dir = tempfile::tempdir()?;
    let store = small_segment_store(&dir)?;
    let (conversation, segment, _item, _op) = create_one(&store, "bounded")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    // Create wrote 3 records; append 10 more (14 committed records total
    // including the append commit) which exactly preserves the reserve.
    let messages: Vec<NewMessage> = (0..10).map(|i| user(&format!("a{i}"))).collect();
    store.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            messages,
        },
        &wait(),
    )?;
    // One more append would consume the transition reserve.
    let error = store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(2),
                messages: vec![user("overflow")],
            },
            &wait(),
        )
        .expect_err("append over reserve");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::SegmentRecords)
    ));
    // Rename would also consume the reserve.
    let rename_error = store
        .rename(
            conversation,
            RenameConversation {
                operation_id: OperationId::generate(),
                name: name("renamed")?,
            },
            &wait(),
        )
        .expect_err("rename over reserve");
    assert!(matches!(
        rename_error,
        StoreError::LimitExceeded(ResourceLimit::SegmentRecords)
    ));
    // The preserved reserve lets the transition itself commit.
    let successor = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(2),
            successor,
            messages: Vec::new(),
        },
        &wait(),
    )?;
    assert_eq!(
        store.head(conversation, &wait())?.expect("head").segment_id,
        successor
    );
    assert_eq!(read_all(&store, conversation, segment)?.len(), 11);
    Ok(())
}

#[test]
fn seed_over_capacity_is_rejected_without_publishing() -> Check {
    let dir = tempfile::tempdir()?;
    let store = small_segment_store(&dir)?;
    let (conversation, segment, _item, _op) = create_one(&store, "seed-bound")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let successor = SegmentId::generate();
    let messages: Vec<NewMessage> = (0..13).map(|i| user(&format!("s{i}"))).collect();
    let error = store
        .transition(
            &mut writer,
            TransitionConversation {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(1),
                successor,
                messages,
            },
            &wait(),
        )
        .expect_err("seed over capacity");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::SegmentRecords)
    ));
    assert_eq!(
        store.head(conversation, &wait())?.expect("head").segment_id,
        segment
    );
    assert!(store.snapshot(conversation, successor, &wait())?.is_none());
    Ok(())
}

#[test]
fn transaction_byte_limit_is_uniform_for_writers_and_scanner() -> Check {
    let dir = tempfile::tempdir()?;
    let store = store_with(
        &dir.path().join("plugin"),
        1024 * 1024,
        1024 * 1024,
        1_000_000,
    )?;
    let (conversation, segment, _item, _op) = create_one(&store, "bytes")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let big = "x".repeat(600_000);
    // Two ~600KiB records plus their commit exceed the 1MiB transaction.
    let two = vec![user(&big), user(&big)];
    let error = store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(1),
                messages: two,
            },
            &wait(),
        )
        .expect_err("transaction too large");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::TransactionBytes)
    ));
    assert_eq!(read_all(&store, conversation, segment)?.len(), 1);
    // A single record within both bounds commits and re-reads cleanly.
    common::append_one(&store, &mut writer, ContentRevision::new(1), &big)?;
    assert_eq!(read_all(&store, conversation, segment)?.len(), 2);
    // A single record over the record bound is rejected before commit.
    let huge = "y".repeat(1024 * 1024 + 100);
    let record_error = store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(2),
                messages: vec![user(&huge)],
            },
            &wait(),
        )
        .expect_err("record too large");
    assert!(matches!(
        record_error,
        StoreError::LimitExceeded(ResourceLimit::RecordBytes)
    ));
    assert_eq!(read_all(&store, conversation, segment)?.len(), 2);
    Ok(())
}

#[test]
fn fork_of_oversized_prefix_fails_without_publishing_destination() -> Check {
    let dir = tempfile::tempdir()?;
    let store = store_with(
        &dir.path().join("plugin"),
        1024 * 1024,
        1024 * 1024,
        1_000_000,
    )?;
    let (conversation, segment, _item, _op) = create_one(&store, "fork-src")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let big = "z".repeat(600_000);
    common::append_one(&store, &mut writer, ContentRevision::new(1), &big)?;
    let (_r, second, _o) = common::append_one(&store, &mut writer, ContentRevision::new(2), &big)?;
    drop(writer);
    let destination = ConversationId::generate();
    let error = store
        .fork(
            north_conversations::ForkConversation {
                operation_id: OperationId::generate(),
                source: north_conversations::MessageRef {
                    conversation_id: conversation,
                    segment_id: segment,
                    item_id: second,
                },
                boundary: north_conversations::MessageBoundary::Through,
                destination,
                name: name("fork-dst")?,
            },
            &wait(),
        )
        .expect_err("oversized fork prefix");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::TransactionBytes)
    ));
    assert!(store.get(destination, &wait())?.is_none());
    Ok(())
}

#[path = "limits/bytes.rs"]
mod bytes;
