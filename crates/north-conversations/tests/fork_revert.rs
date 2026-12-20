//! Fork and revert copying semantics.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, name, read_all, temp_store, user, wait};
use north_conversations::{
    ContentRevision, ConversationId, ConversationStore, ForkConversation, InvalidInput, ItemId,
    MessageBoundary, MessageRef, OperationId, RevertConversation, SegmentId, SegmentOrigin,
    StoreError, TransitionConversation,
};

fn ref_to(conversation: ConversationId, segment: SegmentId, item: ItemId) -> MessageRef {
    MessageRef {
        conversation_id: conversation,
        segment_id: segment,
        item_id: item,
    }
}

#[test]
fn fork_through_copies_prefix_with_fresh_ids_and_provenance() -> Check {
    let (_dir, store) = temp_store()?;
    let conversation = ConversationId::generate();
    let m1 = user("m1");
    let m2 = user("m2");
    let m3 = user("m3");
    let (id1, id2, id3) = (m1.id, m2.id, m3.id);
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("source")?,
            messages: vec![m1, m2, m3],
        },
        &wait(),
    )?;
    let segment = SegmentId::root(conversation);
    let destination = ConversationId::generate();
    let receipt = store
        .fork(
            ForkConversation {
                operation_id: OperationId::generate(),
                source: ref_to(conversation, segment, id2),
                boundary: MessageBoundary::Through,
                destination,
                name: name("branch")?,
            },
            &wait(),
        )?
        .expect("fork receipt");
    assert_eq!(receipt.conversation_id, destination);

    let copied = read_all(&store, destination, SegmentId::root(destination))?;
    assert_eq!(copied.len(), 2);
    assert_eq!(copied[0].message.text(), "m1");
    assert_eq!(copied[1].message.text(), "m2");
    assert_ne!(copied[0].reference.item_id, id1);
    assert_ne!(copied[1].reference.item_id, id2);

    let info = store.get(destination, &wait())?.expect("dest info");
    assert!(matches!(
        info.metadata.origin,
        SegmentOrigin::Fork { source } if source == ref_to(conversation, segment, id2)
    ));
    // The original is unchanged (id3 was not forked, nothing deleted).
    assert_eq!(read_all(&store, conversation, segment)?.len(), 3);
    let _ = id3;
    Ok(())
}

#[test]
fn fork_before_first_message_creates_empty_destination() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, first, _op) = create_one(&store, "source")?;
    let destination = ConversationId::generate();
    store
        .fork(
            ForkConversation {
                operation_id: OperationId::generate(),
                source: ref_to(conversation, segment, first),
                boundary: MessageBoundary::Before,
                destination,
                name: name("empty-branch")?,
            },
            &wait(),
        )?
        .expect("fork receipt");
    assert!(matches!(
        read_all(&store, destination, SegmentId::root(destination))?.as_slice(),
        []
    ));
    Ok(())
}

#[test]
fn fork_missing_source_is_none_without_destination() -> Check {
    let (_dir, store) = temp_store()?;
    let destination = ConversationId::generate();
    let result = store.fork(
        ForkConversation {
            operation_id: OperationId::generate(),
            source: ref_to(
                ConversationId::generate(),
                SegmentId::generate(),
                ItemId::generate(),
            ),
            boundary: MessageBoundary::Through,
            destination,
            name: name("never")?,
        },
        &wait(),
    )?;
    assert!(result.is_none());
    assert!(store.get(destination, &wait())?.is_none());
    Ok(())
}

#[test]
fn fork_retry_returns_original_receipt() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, first, _op) = create_one(&store, "source")?;
    let destination = ConversationId::generate();
    let request = ForkConversation {
        operation_id: OperationId::generate(),
        source: ref_to(conversation, segment, first),
        boundary: MessageBoundary::Through,
        destination,
        name: name("branch")?,
    };
    let first_receipt = store.fork(request.clone(), &wait())?.expect("first");
    let retry = store.fork(request, &wait())?.expect("retry");
    assert_eq!(first_receipt, retry);
    Ok(())
}

#[test]
fn revert_publishes_historical_prefix_as_new_segment() -> Check {
    let (_dir, store) = temp_store()?;
    let conversation = ConversationId::generate();
    let m1 = user("a1");
    let m2 = user("a2");
    let (id1, id2) = (m1.id, m2.id);
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("revertable")?,
            messages: vec![m1, m2],
        },
        &wait(),
    )?;
    let seg_a = SegmentId::root(conversation);
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_b = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            successor: seg_b,
            messages: vec![user("b1")],
        },
        &wait(),
    )?;

    let seg_c = SegmentId::generate();
    let receipt = store
        .revert(
            &mut writer,
            RevertConversation {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(2),
                source: ref_to(conversation, seg_a, id2),
                boundary: MessageBoundary::Through,
                successor: seg_c,
            },
            &wait(),
        )?
        .expect("revert receipt");
    assert_eq!(receipt.segment_id, seg_c);

    let head = store.head(conversation, &wait())?.expect("head");
    assert_eq!(head.segment_id, seg_c);
    let copied = read_all(&store, conversation, seg_c)?;
    assert_eq!(copied.len(), 2);
    assert_eq!(copied[0].message.text(), "a1");
    assert_ne!(copied[1].reference.item_id, id2);
    let _ = id1;

    let info = store.get(conversation, &wait())?.expect("info");
    assert_eq!(info.metadata.previous, Some(seg_b));
    assert!(matches!(
        info.metadata.origin,
        SegmentOrigin::Revert { source } if source == ref_to(conversation, seg_a, id2)
    ));
    // Earlier segments are untouched.
    assert_eq!(read_all(&store, conversation, seg_a)?.len(), 2);
    assert_eq!(read_all(&store, conversation, seg_b)?.len(), 1);
    Ok(())
}

#[test]
fn revert_missing_and_foreign_sources() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, first, _op) = create_one(&store, "mine")?;
    let (other, _oseg, oitem, _oop) = create_one(&store, "other")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");

    let missing = store.revert(
        &mut writer,
        RevertConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            source: ref_to(conversation, segment, ItemId::generate()),
            boundary: MessageBoundary::Through,
            successor: SegmentId::generate(),
        },
        &wait(),
    )?;
    assert!(missing.is_none());

    let foreign = store.revert(
        &mut writer,
        RevertConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            source: ref_to(other, SegmentId::root(other), oitem),
            boundary: MessageBoundary::Through,
            successor: SegmentId::generate(),
        },
        &wait(),
    );
    assert!(matches!(
        foreign,
        Err(StoreError::InvalidInput(InvalidInput::InvalidSource))
    ));
    let _ = first;
    Ok(())
}

#[test]
fn fork_from_historical_segment_after_transition() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, seg_a, first, _op) = create_one(&store, "historical")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_b = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            successor: seg_b,
            messages: vec![user("b1")],
        },
        &wait(),
    )?;
    drop(writer);

    // Forking from the historical root segment still works after compaction.
    let destination = ConversationId::generate();
    store
        .fork(
            ForkConversation {
                operation_id: OperationId::generate(),
                source: ref_to(conversation, seg_a, first),
                boundary: MessageBoundary::Through,
                destination,
                name: name("from-history")?,
            },
            &wait(),
        )?
        .expect("fork receipt");
    let copied = read_all(&store, destination, SegmentId::root(destination))?;
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].message.text(), "hello from historical");
    Ok(())
}

#[path = "fork_revert/retry.rs"]
mod retry;
