//! Transaction-byte bounds enforced before any record is retained or written.
#![cfg(feature = "jsonl")]

use super::common::{Check, create_one, name, user, wait};
use super::{SegmentId, store_with};
use north_conversations::{
    ContentRevision, ConversationId, ConversationStore, OperationId, ResourceLimit, StoreError,
    TransitionConversation,
};

#[test]
fn create_over_transaction_bytes_is_rejected_without_publishing() -> Check {
    let dir = tempfile::tempdir()?;
    let store = store_with(
        &dir.path().join("plugin"),
        1024 * 1024,
        1024 * 1024,
        1_000_000,
    )?;
    let conversation = ConversationId::generate();
    let big = "q".repeat(600_000);
    let error = store
        .create(
            north_conversations::CreateConversation {
                id: conversation,
                operation_id: OperationId::generate(),
                name: name("too-big")?,
                messages: vec![user(&big), user(&big)],
            },
            &wait(),
        )
        .expect_err("transaction too large");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::TransactionBytes)
    ));
    assert!(store.get(conversation, &wait())?.is_none());
    Ok(())
}

#[test]
fn seed_over_transaction_bytes_is_rejected_without_publishing() -> Check {
    let dir = tempfile::tempdir()?;
    let store = store_with(
        &dir.path().join("plugin"),
        1024 * 1024,
        1024 * 1024,
        1_000_000,
    )?;
    let (conversation, segment, _item, _op) = create_one(&store, "seed-bytes")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let successor = SegmentId::generate();
    let big = "q".repeat(600_000);
    let error = store
        .transition(
            &mut writer,
            TransitionConversation {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(1),
                successor,
                messages: vec![user(&big), user(&big)],
            },
            &wait(),
        )
        .expect_err("seed transaction too large");
    assert!(matches!(
        error,
        StoreError::LimitExceeded(ResourceLimit::TransactionBytes)
    ));
    assert_eq!(
        store.head(conversation, &wait())?.expect("head").segment_id,
        segment
    );
    assert!(store.snapshot(conversation, successor, &wait())?.is_none());
    Ok(())
}
