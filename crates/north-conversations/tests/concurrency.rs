//! Real thread concurrency over one store directory.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, append_one, create_one, name, read_all, temp_store, wait};
use north_conversations::{
    ContentRevision, ConversationStore, RenameConversation, StoreError, Wait,
};
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[test]
fn second_writer_waits_until_first_releases() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "contended")?;
    let store = Arc::new(store);
    let first_writer = store
        .acquire_writer(conversation, &wait())?
        .expect("first writer");

    let (tx, rx) = mpsc::channel::<bool>();
    let thread_store = store.clone();
    let handle = std::thread::spawn(move || {
        let acquired = thread_store.acquire_writer(conversation, &wait());
        let ok = matches!(acquired, Ok(Some(_)));
        let _ = tx.send(ok);
        acquired
    });
    // The contender must not acquire while the first writer is held.
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    store.release_writer(first_writer)?;
    assert!(rx.recv_timeout(Duration::from_secs(10))?);
    let mut second_writer = handle
        .join()
        .expect("thread")
        .expect("writer result")
        .expect("writer");
    append_one(
        &store,
        &mut second_writer,
        ContentRevision::new(1),
        "second",
    )?;
    assert_eq!(read_all(&store, conversation, segment)?.len(), 2);
    Ok(())
}

#[test]
fn cancelled_wait_leaves_owner_unaffected() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "cancelled-wait")?;
    let store = Arc::new(store);
    let mut owner = store.acquire_writer(conversation, &wait())?.expect("owner");
    let token = Wait::new(Duration::from_secs(1)).cancellation;
    let thread_token = token.clone();
    let thread_store = store.clone();
    let handle = std::thread::spawn(move || {
        thread_store.acquire_writer(
            conversation,
            &Wait::with_cancellation(Duration::from_secs(30), thread_token),
        )
    });
    std::thread::sleep(Duration::from_millis(100));
    token.cancel();
    let joined = handle.join().expect("thread");
    assert!(
        matches!(joined, Err(StoreError::Cancelled)),
        "got {joined:?}"
    );
    append_one(
        &store,
        &mut owner,
        ContentRevision::new(1),
        "owner still works",
    )?;
    Ok(())
}

#[test]
fn writer_wait_can_time_out() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "timeout")?;
    let _owner = store.acquire_writer(conversation, &wait())?.expect("owner");
    let error = store
        .acquire_writer(conversation, &Wait::new(Duration::from_millis(60)))
        .expect_err("timeout");
    assert!(matches!(error, StoreError::TimedOut));
    Ok(())
}

#[test]
fn rename_runs_while_writer_is_held_without_touching_content() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "before")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    store.rename(
        conversation,
        RenameConversation {
            operation_id: north_conversations::OperationId::generate(),
            name: name("renamed-under-writer")?,
        },
        &wait(),
    )?;
    let info = store.get(conversation, &wait())?.expect("info");
    assert_eq!(info.metadata.name.as_str(), "renamed-under-writer");
    assert_eq!(info.version.content_revision.get(), 1);
    // The writer's expected content revision is still valid.
    append_one(&store, &mut writer, ContentRevision::new(1), "after rename")?;
    let info = store.get(conversation, &wait())?.expect("info");
    assert_eq!(info.metadata.name.as_str(), "renamed-under-writer");
    assert_eq!(read_all(&store, conversation, segment)?.len(), 2);
    Ok(())
}

#[test]
fn independent_conversations_progress_independently() -> Check {
    let (_dir, store) = temp_store()?;
    let (first, first_segment, _i, _o) = create_one(&store, "first")?;
    let (second, second_segment, _i, _o) = create_one(&store, "second")?;
    let store = Arc::new(store);
    let mut writer_first = store.acquire_writer(first, &wait())?.expect("writer first");
    let mut writer_second = store
        .acquire_writer(second, &wait())?
        .expect("writer second");
    append_one(&store, &mut writer_first, ContentRevision::new(1), "f2")?;
    append_one(&store, &mut writer_second, ContentRevision::new(1), "s2")?;
    append_one(&store, &mut writer_first, ContentRevision::new(2), "f3")?;
    assert_eq!(read_all(&store, first, first_segment)?.len(), 3);
    assert_eq!(read_all(&store, second, second_segment)?.len(), 2);
    Ok(())
}

#[path = "concurrency/reads.rs"]
mod reads;
