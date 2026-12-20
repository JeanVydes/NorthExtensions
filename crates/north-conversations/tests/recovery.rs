//! Interrupted-write recovery: representative on-disk states built
//! explicitly, plus idempotent retry after a committed-but-unanswered append.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, append_one, create_one, read_all, store_at, temp_store, user, wait};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationStore, ItemId, OperationId, SegmentId,
    TransitionConversation,
};
use std::path::PathBuf;

fn segment_file(
    dir: &std::path::Path,
    conversation: north_conversations::ConversationId,
    segment: SegmentId,
) -> PathBuf {
    dir.join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{segment}.jsonl"))
}

#[test]
fn complete_records_without_commit_are_invisible_and_recoverable() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "tail")?;
    let file = segment_file(dir.path(), conversation, segment);
    let original = std::fs::read_to_string(&file)?;
    let lines: Vec<&str> = original.lines().collect();
    // Clone the message line with the next sequence and a fresh identity.
    let message_line = lines.get(1).copied().expect("message line");
    let cloned = message_line
        .replacen("\"sequence\":1", "\"sequence\":3", 1)
        .replace(
            &format!("\"id\":\"{}\"", {
                // Extract the existing id by locating the field textually.
                let start = message_line.find("\"id\":\"").expect("id") + 6;
                &message_line[start..start + 36]
            }),
            &format!("\"id\":\"{}\"", ItemId::generate()),
        );
    std::fs::write(&file, format!("{original}{cloned}\n"))?;

    // The uncommitted record is not part of the visible history.
    assert_eq!(read_all(&store, conversation, segment)?.len(), 1);

    // The next append discards exactly the recoverable tail.
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    append_one(&store, &mut writer, ContentRevision::new(1), "committed")?;
    let entries = read_all(&store, conversation, segment)?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].message.text(), "committed");
    assert_eq!(entries[1].sequence.get(), 3);
    Ok(())
}

#[test]
fn incomplete_final_line_is_invisible_and_recoverable() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "partial")?;
    let file = segment_file(dir.path(), conversation, segment);
    let mut bytes = std::fs::read(&file)?;
    bytes.extend_from_slice(b"{\"id\":\"partial-write-without-delimiter");
    std::fs::write(&file, &bytes)?;

    assert_eq!(read_all(&store, conversation, segment)?.len(), 1);
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    append_one(&store, &mut writer, ContentRevision::new(1), "after")?;
    assert_eq!(read_all(&store, conversation, segment)?.len(), 2);
    Ok(())
}

#[test]
fn retry_after_commit_before_answer_is_idempotent() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "answered-late")?;
    let operation = OperationId::generate();
    let message = user("maybe answered");
    let request = AppendMessages {
        operation_id: operation,
        expected: ContentRevision::new(1),
        messages: vec![message.clone()],
    };
    {
        let mut writer = store
            .acquire_writer(conversation, &wait())?
            .expect("writer");
        store.append(&mut writer, request.clone(), &wait())?;
    }
    drop(store);
    let reopened = store_at(&dir.path().join("plugin"))?;
    let mut writer = reopened
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let retry = reopened.append(&mut writer, request, &wait())?;
    assert_eq!(retry.revision.get(), 2);
    assert_eq!(read_all(&reopened, conversation, segment)?.len(), 2);
    let _ = message;
    Ok(())
}

#[test]
fn prepared_successor_without_transition_is_unreachable() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, seg_a, _item, _op) = create_one(&store, "prepared")?;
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
            messages: vec![user("b")],
        },
        &wait(),
    )?;
    drop(writer);

    // Rewind the predecessor to its pre-transition bytes: the successor
    // file remains on disk but is no longer reachable or the head.
    let file_a = segment_file(dir.path(), conversation, seg_a);
    let text = std::fs::read_to_string(&file_a)?;
    let lines: Vec<&str> = text.lines().collect();
    let kept = &lines[..lines.len().saturating_sub(2)];
    std::fs::write(&file_a, format!("{}\n", kept.join("\n")))?;

    let head = store.head(conversation, &wait())?.expect("head");
    assert_eq!(head.segment_id, seg_a);
    let info = store.get(conversation, &wait())?.expect("info");
    assert!(info.metadata.next.is_none());

    // A fresh transition to a different successor still works.
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_c = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: ContentRevision::new(1),
            successor: seg_c,
            messages: vec![user("c")],
        },
        &wait(),
    )?;
    assert_eq!(
        store.head(conversation, &wait())?.expect("head").segment_id,
        seg_c
    );
    Ok(())
}

#[test]
fn tampered_seed_content_is_corruption() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _seg_a, _item, _op) = create_one(&store, "seed-digest")?;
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
            messages: vec![user("seeded")],
        },
        &wait(),
    )?;
    drop(writer);
    let file_b = segment_file(dir.path(), conversation, seg_b);
    let text = std::fs::read_to_string(&file_b)?;
    let tampered = text.replacen("seeded", "tampered", 1);
    assert_ne!(tampered, text);
    std::fs::write(&file_b, tampered)?;
    let error = store.get(conversation, &wait()).expect_err("tampered seed");
    assert!(matches!(error, north_conversations::StoreError::Corrupt(_)));
    Ok(())
}

#[test]
fn repeated_reopen_is_deterministic() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "stable")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    append_one(&store, &mut writer, ContentRevision::new(1), "second")?;
    drop(writer);
    drop(store);
    let mut histories = Vec::new();
    for _ in 0..3 {
        let reopened = store_at(&dir.path().join("plugin"))?;
        let entries = read_all(&reopened, conversation, segment)?;
        histories.push(
            entries
                .iter()
                .map(|entry| {
                    (
                        entry.reference.item_id,
                        entry.sequence,
                        entry.message.clone(),
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(histories[0], histories[1]);
    assert_eq!(histories[1], histories[2]);
    Ok(())
}

#[test]
fn transition_retry_after_lost_predecessor_commit_completes_once() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, seg_a, _item, _op) = create_one(&store, "lost-transition")?;
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let seg_b = SegmentId::generate();
    let request = TransitionConversation {
        operation_id: OperationId::generate(),
        expected: ContentRevision::new(1),
        successor: seg_b,
        messages: vec![user("b1")],
    };
    let first = store.transition(&mut writer, request.clone(), &wait())?;

    // Simulate a crash after the successor was published but before the
    // predecessor transition commit became durable: rewind A by its last
    // two lines (transition metadata + commit), leaving B unreachable.
    let file_a = segment_file(dir.path(), conversation, seg_a);
    let text = std::fs::read_to_string(&file_a)?;
    let lines: Vec<&str> = text.lines().collect();
    let kept = &lines[..lines.len().saturating_sub(2)];
    std::fs::write(&file_a, format!("{}\n", kept.join("\n")))?;
    assert_eq!(
        store.head(conversation, &wait())?.expect("head").segment_id,
        seg_a
    );

    // Exact retry reconciles the prepared successor and commits once.
    let retry = store.transition(&mut writer, request, &wait())?;
    assert_eq!(retry, first);
    // The reconciled successor is durable and complete, not a bare file.
    assert_eq!(
        read_all(&store, conversation, seg_b)?[0].message.text(),
        "b1"
    );
    assert_eq!(
        store.head(conversation, &wait())?.expect("head").segment_id,
        seg_b
    );
    assert_eq!(read_all(&store, conversation, seg_b)?.len(), 1);
    let conv_dir = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    let files: Vec<_> = std::fs::read_dir(&conv_dir)?
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    assert_eq!(files.len(), 2, "exactly one successor file must exist");
    Ok(())
}
