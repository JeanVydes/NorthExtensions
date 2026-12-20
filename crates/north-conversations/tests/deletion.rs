//! Deletion: folders disappear, forks survive, identities stay retired.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, name, read_all, store_at, temp_store, wait};
use north_conversations::{
    ConversationId, ConversationStore, ForkConversation, MessageBoundary, MessageRef, OperationId,
    SegmentId, StoreError,
};

#[test]
fn delete_removes_folder_and_fork_survives_reopen() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, first, _op) = create_one(&store, "original")?;
    let destination = ConversationId::generate();
    store
        .fork(
            ForkConversation {
                operation_id: OperationId::generate(),
                source: MessageRef {
                    conversation_id: conversation,
                    segment_id: segment,
                    item_id: first,
                },
                boundary: MessageBoundary::Through,
                destination,
                name: name("branch")?,
            },
            &wait(),
        )?
        .expect("fork");

    let writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    store.delete(writer, &wait())?;

    let folder = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    assert!(!folder.exists());
    assert!(store.get(conversation, &wait())?.is_none());
    let resolved = store.resolve(
        MessageRef {
            conversation_id: conversation,
            segment_id: segment,
            item_id: first,
        },
        &wait(),
    )?;
    assert!(resolved.is_none());

    drop(store);
    let reopened = store_at(&dir.path().join("plugin"))?;
    let copied = read_all(&reopened, destination, SegmentId::root(destination))?;
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].message.text(), "hello from original");
    Ok(())
}

#[test]
fn retired_identity_cannot_be_recreated_by_old_or_new_create() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, create_operation) = create_one(&store, "doomed")?;
    let writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    store.delete(writer, &wait())?;

    let retry_old = store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: create_operation,
            name: name("doomed")?,
            messages: vec![common::user("resurrect")],
        },
        &wait(),
    );
    assert!(matches!(
        retry_old,
        Err(StoreError::RetiredConversation { conversation: id }) if id == conversation
    ));

    let retry_new = store.create(
        north_conversations::CreateConversation {
            id: conversation,
            operation_id: OperationId::generate(),
            name: name("doomed")?,
            messages: Vec::new(),
        },
        &wait(),
    );
    assert!(matches!(
        retry_new,
        Err(StoreError::RetiredConversation { .. })
    ));
    assert!(store.acquire_writer(conversation, &wait())?.is_none());
    Ok(())
}

#[test]
fn interrupted_delete_is_completed_on_open() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "interrupted")?;
    let folder = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    assert!(folder.exists());
    // Simulate a crash after the retired marker became durable.
    let marker = dir
        .path()
        .join("plugin/retired")
        .join(format!("{conversation}.retired"));
    std::fs::write(&marker, conversation.to_string())?;
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    assert!(!folder.exists());
    assert!(reopened.get(conversation, &wait())?.is_none());
    let _ = segment;
    Ok(())
}

#[test]
fn corrupt_conversation_can_be_deleted() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "corrupt-doomed")?;
    let segment_file = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{segment}.jsonl"));
    let mut bytes = std::fs::read(&segment_file)?;
    bytes.push(b'\n');
    bytes.extend_from_slice(b"garbage\n");
    std::fs::write(&segment_file, &bytes)?;
    assert!(matches!(
        store.get(conversation, &wait()),
        Err(StoreError::Corrupt(_))
    ));

    let writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer for corrupt conversation");
    store.delete(writer, &wait())?;
    assert!(!segment_file.exists());
    Ok(())
}

#[test]
fn interrupted_delete_after_rename_is_completed_on_open() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "after-rename")?;
    let folder = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    let staging = dir
        .path()
        .join("plugin/staging")
        .join(format!("delete-{conversation}"));
    std::fs::write(
        dir.path()
            .join("plugin/retired")
            .join(format!("{conversation}.retired")),
        conversation.to_string(),
    )?;
    std::fs::rename(&folder, &staging)?;
    assert!(!folder.exists() && staging.exists());
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    assert!(!staging.exists());
    assert!(reopened.get(conversation, &wait())?.is_none());
    Ok(())
}

#[test]
fn interrupted_delete_during_cleanup_is_completed_on_open() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "during-cleanup")?;
    let folder = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    let staging = dir
        .path()
        .join("plugin/staging")
        .join(format!("delete-{conversation}"));
    std::fs::write(
        dir.path()
            .join("plugin/retired")
            .join(format!("{conversation}.retired")),
        conversation.to_string(),
    )?;
    std::fs::rename(&folder, &staging)?;
    // Partial cleanup: remove one file, leave the rest behind.
    std::fs::remove_file(staging.join(format!("{segment}.jsonl")))?;
    std::fs::write(staging.join("leftover.tmp"), "partial")?;
    drop(store);

    let reopened = store_at(&dir.path().join("plugin"))?;
    assert!(!staging.exists());
    assert!(reopened.get(conversation, &wait())?.is_none());
    Ok(())
}

#[test]
fn retired_marker_blocks_live_instance_reads() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, first, _op) = create_one(&store, "retired-live")?;
    let (other, _oseg, _oitem, _oop) = create_one(&store, "still-live")?;
    // Simulate a crashed delete decision on this still-open instance.
    std::fs::write(
        dir.path()
            .join("plugin/retired")
            .join(format!("{conversation}.retired")),
        conversation.to_string(),
    )?;
    assert!(store.get(conversation, &wait())?.is_none());
    assert!(store.head(conversation, &wait())?.is_none());
    assert!(store.snapshot(conversation, segment, &wait())?.is_none());
    let resolved = store.resolve(
        MessageRef {
            conversation_id: conversation,
            segment_id: segment,
            item_id: first,
        },
        &wait(),
    )?;
    assert!(resolved.is_none());
    assert!(store.acquire_writer(conversation, &wait())?.is_none());
    let forked = store.fork(
        ForkConversation {
            operation_id: OperationId::generate(),
            source: MessageRef {
                conversation_id: conversation,
                segment_id: segment,
                item_id: first,
            },
            boundary: MessageBoundary::Through,
            destination: ConversationId::generate(),
            name: name("branch")?,
        },
        &wait(),
    )?;
    assert!(forked.is_none());
    let page = store.list(
        north_conversations::ConversationQuery {
            after: None,
            limit: common::page(10)?,
        },
        &wait(),
    )?;
    let listed: Vec<ConversationId> = page
        .entries
        .iter()
        .map(|listing| match listing {
            north_conversations::ConversationListing::Available(info) => {
                info.metadata.conversation_id
            }
            north_conversations::ConversationListing::Unavailable { id, .. } => *id,
        })
        .collect();
    assert_eq!(listed, vec![other]);
    Ok(())
}
