//! Deletion: folders disappear, forks survive, identities stay retired.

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
