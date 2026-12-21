//! Commit semantics: idempotency, conflicts, rename, and transitions.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, append_one, create_one, name, read_all, temp_store, user, wait};
use north_conversations::{
    AppendMessages, CommitReceipt, ContentRevision, ConversationStore, InvalidInput, ItemId,
    NewMessage, OperationId, RenameConversation, SegmentId, StoreError, TransitionConversation,
};

#[test]
fn append_retry_returns_original_receipt_without_duplicating() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "idem")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let message = user("once");
    let request = AppendMessages {
        operation_id: OperationId::generate(),
        expected: ContentRevision::new(1),
        messages: vec![message.clone()],
    };
    let first: CommitReceipt = store.append(&mut writer, request.clone(), &wait())?;
    let retry = store.append(&mut writer, request, &wait())?;
    assert_eq!(first, retry);
    let entries = read_all(&store, conversation, segment)?;
    assert_eq!(entries.len(), 2);

    // A later modification does not change the original receipt.
    append_one(&store, &mut writer, ContentRevision::new(2), "later")?;
    let retry_request = AppendMessages {
        operation_id: first.operation_id,
        expected: ContentRevision::new(1),
        messages: vec![message],
    };
    let retry = store.append(&mut writer, retry_request, &wait())?;
    assert_eq!(first, retry);
    assert_eq!(read_all(&store, conversation, segment)?.len(), 3);
    Ok(())
}

#[test]
fn operation_reuse_with_different_content_conflicts() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "conflict")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let operation = OperationId::generate();
    store.append(
        &mut writer,
        AppendMessages {
            operation_id: operation,
            expected: ContentRevision::new(1),
            messages: vec![user("original")],
        },
        &wait(),
    )?;
    let error = store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: operation,
                expected: ContentRevision::new(1),
                messages: vec![user("different")],
            },
            &wait(),
        )
        .expect_err("conflict");
    assert!(matches!(error, StoreError::OperationConflict { operation: op } if op == operation));
    assert_eq!(read_all(&store, conversation, segment)?.len(), 2);
    Ok(())
}

#[test]
fn stale_revision_is_a_typed_conflict() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "stale")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let error = store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(9),
                messages: vec![user("late")],
            },
            &wait(),
        )
        .expect_err("stale");
    assert!(matches!(
        error,
        StoreError::RevisionConflict { expected, actual }
        if expected == ContentRevision::new(9) && actual == ContentRevision::new(1)
    ));
    Ok(())
}

#[test]
fn rename_preserves_content_revision_and_is_idempotent() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "before")?;
    let request = RenameConversation {
        operation_id: OperationId::generate(),
        name: name("after")?,
    };
    let first = store.rename(conversation, request.clone(), &wait())?;
    assert_eq!(first.content_revision.get(), 1);
    assert_eq!(first.revision.get(), 2);
    let retry = store.rename(conversation, request, &wait())?;
    assert_eq!(first, retry);
    let info = store.get(conversation, &wait())?.expect("info");
    assert_eq!(info.metadata.name.as_str(), "after");
    assert_eq!(info.version.content_revision.get(), 1);
    assert_eq!(read_all(&store, conversation, segment)?.len(), 1);
    Ok(())
}

#[test]
fn empty_append_and_duplicate_item_are_rejected() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, first_item, _op) = create_one(&store, "checks")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let empty = store.append(
        &mut writer,
        AppendMessages {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            messages: Vec::new(),
        },
        &wait(),
    );
    assert!(matches!(
        empty,
        Err(StoreError::InvalidInput(InvalidInput::EmptyAppend))
    ));
    let duplicate = NewMessage {
        evidence: north_conversations::MessageEvidence::default(),
        id: first_item,
        message: norte_core::Message::user("copy"),
        provenance: north_conversations::MessageProvenance::User,
    };
    let error = store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(1),
                messages: vec![duplicate],
            },
            &wait(),
        )
        .expect_err("duplicate");
    assert!(matches!(error, StoreError::DuplicateItem { item } if item == first_item));
    let _ = segment;
    Ok(())
}

#[test]
fn transition_publishes_successor_and_keeps_history() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, first_segment, _item, _op) = create_one(&store, "chain")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    append_one(&store, &mut writer, ContentRevision::new(1), "second")?;

    let second_segment = SegmentId::generate();
    let transition = TransitionConversation {
        operation_id: OperationId::generate(),
        expected: ContentRevision::new(2),
        successor: second_segment,
        messages: vec![user("summary")],
    };
    let receipt = store.transition(&mut writer, transition.clone(), &wait())?;
    assert_eq!(receipt.segment_id, second_segment);
    assert_eq!(receipt.revision.get(), 3);
    assert_eq!(receipt.content_revision.get(), 3);

    let head = store.head(conversation, &wait())?.expect("head");
    assert_eq!(head.segment_id, second_segment);
    assert_eq!(read_all(&store, conversation, second_segment)?.len(), 1);
    assert_eq!(read_all(&store, conversation, first_segment)?.len(), 2);

    // Appending continues in the successor; the historical segment is intact.
    let (receipt, _item, _op) = append_one(&store, &mut writer, ContentRevision::new(3), "next")?;
    assert_eq!(receipt.segment_id, second_segment);
    assert_eq!(read_all(&store, conversation, second_segment)?.len(), 2);
    assert_eq!(read_all(&store, conversation, first_segment)?.len(), 2);

    // Exact retry of the whole transition returns the original receipt,
    // even though the conversation has moved on.
    let retry = store.transition(&mut writer, transition, &wait())?;
    assert_eq!(retry.revision.get(), 3);
    assert_eq!(retry.segment_id, second_segment);
    Ok(())
}

#[test]
fn stale_transition_publishes_no_segment() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, first_segment, _item, _op) = create_one(&store, "stale-transition")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let successor = SegmentId::generate();
    let error = store
        .transition(
            &mut writer,
            TransitionConversation {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(7),
                successor,
                messages: vec![user("never")],
            },
            &wait(),
        )
        .expect_err("stale transition");
    assert!(matches!(error, StoreError::RevisionConflict { .. }));
    let head = store.head(conversation, &wait())?.expect("head");
    assert_eq!(head.segment_id, first_segment);
    let segment_file = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{successor}.jsonl"));
    assert!(!segment_file.exists());
    let _ = ItemId::generate();
    Ok(())
}
