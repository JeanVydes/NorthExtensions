//! Concurrent reads during appends, transitions and deletion.
#![cfg(feature = "jsonl")]

use super::common::{self, Check, append_one, create_one, temp_store, wait};
use north_conversations::{ContentRevision, ConversationStore};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn reads_work_while_writer_held_and_stay_consistent_during_appends() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "readable")?;
    let store = Arc::new(store);
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    // The logical writer is held (as across inference/tool work); readers
    // do not need it and proceed under the commit lock only.
    let snapshot = store
        .head(conversation, &wait())?
        .expect("head while writer held");
    let page = store.read(
        north_conversations::ReadRequest {
            snapshot: snapshot.clone(),
            after: None,
            limit: common::page(10)?,
        },
        &wait(),
    )?;
    assert_eq!(page.entries.len(), 1);

    let thread_store = store.clone();
    let handle = std::thread::spawn(move || {
        let mut expected = ContentRevision::new(1);
        for i in 0..12 {
            let (receipt, _item, _op) =
                append_one(&thread_store, &mut writer, expected, &format!("append-{i}"))
                    .expect("append in thread");
            expected = receipt.content_revision;
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let mut last_revision = 0_u64;
    for _ in 0..40 {
        let head = store
            .head(conversation, &wait())?
            .expect("head during appends");
        assert!(head.version.revision.get() >= last_revision);
        last_revision = head.version.revision.get();
        let page = store.read(
            north_conversations::ReadRequest {
                snapshot: head.clone(),
                after: None,
                limit: common::page(256)?,
            },
            &wait(),
        )?;
        // Every returned entry is at or before the snapshot commit.
        assert!(
            page.entries
                .iter()
                .all(|entry| entry.sequence.get() < head.through.get())
        );
        let info = store
            .get(conversation, &wait())?
            .expect("info during appends");
        assert!(info.version.revision.get() >= last_revision);
    }
    handle.join().expect("appender thread");
    Ok(())
}

#[test]
fn reads_stay_consistent_during_transitions() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "transitioning")?;
    let store = Arc::new(store);
    let thread_store = store.clone();
    let handle = std::thread::spawn(move || {
        let mut writer = thread_store
            .acquire_writer(conversation, &wait())
            .expect("acquire in thread")
            .expect("writer");
        let mut expected = ContentRevision::new(1);
        for _ in 0..3 {
            let receipt = thread_store
                .transition(
                    &mut writer,
                    north_conversations::TransitionConversation {
                        operation_id: north_conversations::OperationId::generate(),
                        expected,
                        successor: north_conversations::SegmentId::generate(),
                        messages: vec![common::user("seed")],
                    },
                    &wait(),
                )
                .expect("transition in thread");
            expected = receipt.content_revision;
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    for _ in 0..40 {
        let head = store.head(conversation, &wait())?.expect("head");
        let page = store.read(
            north_conversations::ReadRequest {
                snapshot: head.clone(),
                after: None,
                limit: common::page(10)?,
            },
            &wait(),
        )?;
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].reference.segment_id, head.segment_id);
    }
    handle.join().expect("transition thread");
    Ok(())
}

#[test]
fn waiting_writer_gets_none_when_holder_deletes() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "doomed-writer")?;
    let store = Arc::new(store);
    let holder = store
        .acquire_writer(conversation, &wait())?
        .expect("holder");
    let (tx, rx) = mpsc::channel::<bool>();
    let thread_store = store.clone();
    let handle = std::thread::spawn(move || {
        let acquired = thread_store.acquire_writer(conversation, &wait());
        let is_none = matches!(acquired, Ok(None));
        let _ = tx.send(is_none);
        acquired
    });
    // The contender is genuinely waiting on the held writer lock.
    assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
    store.delete(holder, &wait())?;
    assert!(rx.recv_timeout(Duration::from_secs(10))?);
    let joined = handle.join().expect("contender thread")?;
    assert!(joined.is_none());
    Ok(())
}

#[test]
fn reads_during_delete_eventually_observe_absence_without_errors() -> Check {
    let (_dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "vanishing")?;
    let store = Arc::new(store);
    let holder = store
        .acquire_writer(conversation, &wait())?
        .expect("holder");
    let (tx, rx) = mpsc::channel::<bool>();
    let thread_store = store.clone();
    let handle = std::thread::spawn(move || {
        let deadline = std::time::Instant::now()
            .checked_add(Duration::from_secs(10))
            .unwrap_or_else(std::time::Instant::now);
        let mut saw_error = false;
        let mut saw_absent = false;
        while std::time::Instant::now() < deadline {
            match thread_store.get(conversation, &wait()) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    saw_absent = true;
                    break;
                }
                Err(_) => {
                    saw_error = true;
                    break;
                }
            }
        }
        let _ = tx.send(saw_absent && !saw_error);
    });
    std::thread::sleep(Duration::from_millis(50));
    store.delete(holder, &wait())?;
    assert!(rx.recv_timeout(Duration::from_secs(15))?);
    handle.join().expect("reader thread");
    Ok(())
}
