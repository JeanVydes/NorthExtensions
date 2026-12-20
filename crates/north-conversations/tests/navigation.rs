//! Segment chains, snapshots, pagination, resolution, and listing.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, append_one, create_one, name, page, temp_store, user, wait};
use norte_core::Digest;
use north_conversations::{
    ContentRevision, ConversationId, ConversationListing, ConversationQuery, ConversationStore,
    InvalidInput, ItemId, OperationId, ReadRequest, SegmentId, StoreError, TransitionConversation,
};

#[test]
fn three_segment_chain_keeps_links_and_metadata() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, seg_a, item_a, _op) = create_one(&store, "chain")?;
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
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(2),
            successor: seg_c,
            messages: vec![user("c1")],
        },
        &wait(),
    )?;

    let head = store.head(conversation, &wait())?.expect("head");
    assert_eq!(head.segment_id, seg_c);
    let info_c = store.get(conversation, &wait())?.expect("info");
    assert_eq!(info_c.metadata.previous, Some(seg_b));
    assert_eq!(info_c.metadata.name.as_str(), "chain");
    let info_a_created = info_c.metadata.created_at;

    let snap_a = store
        .snapshot(conversation, seg_a, &wait())?
        .expect("snap a");
    let snap_b = store
        .snapshot(conversation, seg_b, &wait())?
        .expect("snap b");
    assert_eq!(snap_a.version.content_revision.get(), 2);
    assert_eq!(snap_b.version.content_revision.get(), 3);

    // Historical references still resolve in their own segments.
    let entry_a = store
        .resolve(
            north_conversations::MessageRef {
                conversation_id: conversation,
                segment_id: seg_a,
                item_id: item_a,
            },
            &wait(),
        )?
        .expect("historical entry");
    assert_eq!(entry_a.message.text(), "hello from chain");

    let page = store.read(
        ReadRequest {
            snapshot: snap_a,
            after: None,
            limit: page(10)?,
        },
        &wait(),
    )?;
    assert_eq!(page.entries.len(), 1);
    let _ = info_a_created;
    Ok(())
}

#[test]
fn snapshot_reads_are_stable_across_later_commits_and_pages() -> Check {
    let (_dir, store) = temp_store()?;
    let conversation = ConversationId::generate();
    let first = user("one");
    let second = user("two");
    let third = user("three");
    store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("pages")?,
            messages: vec![first, second, third],
        },
        &wait(),
    )?;
    let snapshot = store.head(conversation, &wait())?.expect("head");

    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    append_one(&store, &mut writer, ContentRevision::new(1), "four")?;
    append_one(&store, &mut writer, ContentRevision::new(2), "five")?;

    let mut texts = Vec::new();
    let mut after = None;
    loop {
        let page = store.read(
            ReadRequest {
                snapshot: snapshot.clone(),
                after,
                limit: page(2)?,
            },
            &wait(),
        )?;
        let done = page.next.is_none();
        after = page.next;
        texts.extend(page.entries.iter().map(|entry| entry.message.text()));
        if done {
            break;
        }
        assert!(texts.len() <= 3);
    }
    assert_eq!(texts, vec!["one", "two", "three"]);
    Ok(())
}

#[test]
fn fabricated_snapshot_digest_is_inconsistent() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "fabricated")?;
    let mut snapshot = store.head(conversation, &wait())?.expect("head");
    snapshot.commit_digest = Digest::of(b"not the stored commit");
    let error = store
        .read(
            ReadRequest {
                snapshot,
                after: None,
                limit: page(10)?,
            },
            &wait(),
        )
        .expect_err("inconsistent");
    assert!(matches!(
        error,
        StoreError::InvalidInput(InvalidInput::InconsistentSnapshot)
    ));
    Ok(())
}

#[test]
fn absent_references_resolve_to_none() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "refs")?;
    let missing_item = store.resolve(
        north_conversations::MessageRef {
            conversation_id: conversation,
            segment_id: segment,
            item_id: ItemId::generate(),
        },
        &wait(),
    )?;
    assert!(missing_item.is_none());
    let missing_conversation = store.resolve(
        north_conversations::MessageRef {
            conversation_id: ConversationId::generate(),
            segment_id: SegmentId::generate(),
            item_id: ItemId::generate(),
        },
        &wait(),
    )?;
    assert!(missing_conversation.is_none());
    assert!(
        store
            .snapshot(conversation, SegmentId::generate(), &wait())?
            .is_none()
    );
    Ok(())
}

#[test]
fn listing_is_identity_ordered_and_paginated() -> Check {
    let (_dir, store) = temp_store()?;
    let mut ids = Vec::new();
    for title in ["one", "two", "three"] {
        let (id, _seg, _item, _op) = create_one(&store, title)?;
        ids.push(id);
    }
    ids.sort();
    let first = store.list(
        ConversationQuery {
            after: None,
            limit: page(2)?,
        },
        &wait(),
    )?;
    assert_eq!(first.entries.len(), 2);
    assert_eq!(
        first.entries.iter().map(listing_id).collect::<Vec<_>>(),
        vec![ids[0], ids[1]]
    );
    let second = store.list(
        ConversationQuery {
            after: first.next,
            limit: page(2)?,
        },
        &wait(),
    )?;
    assert_eq!(
        second.entries.iter().map(listing_id).collect::<Vec<_>>(),
        vec![ids[2]]
    );
    assert!(second.next.is_none());
    Ok(())
}

fn listing_id(listing: &ConversationListing) -> ConversationId {
    match listing {
        ConversationListing::Available(info) => info.metadata.conversation_id,
        ConversationListing::Unavailable { id, .. } => *id,
    }
}

#[test]
fn snapshot_becomes_unavailable_after_delete() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "doomed-snapshot")?;
    let snapshot = store.head(conversation, &wait())?.expect("head");
    let writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    store.delete(writer, &wait())?;
    let error = store
        .read(
            ReadRequest {
                snapshot,
                after: None,
                limit: page(10)?,
            },
            &wait(),
        )
        .expect_err("deleted snapshot");
    assert!(matches!(error, StoreError::SnapshotUnavailable));
    Ok(())
}

#[path = "navigation/contiguous.rs"]
mod contiguous;
