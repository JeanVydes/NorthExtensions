//! Filesystem security: symlinks, special files, permissions, writer scope.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, store_at, temp_store, user, wait};
use north_conversations::{
    AppendMessages, ContentRevision, ConversationId, ConversationStore, InvalidInput, OperationId,
    SegmentId, StoreError,
};
use std::path::PathBuf;

fn segment_file(
    dir: &std::path::Path,
    conversation: ConversationId,
    segment: SegmentId,
) -> PathBuf {
    dir.join("plugin/data")
        .join(conversation.to_string())
        .join(format!("{segment}.jsonl"))
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> Check<u32> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o777)
}

#[test]
#[cfg(unix)]
fn symlink_segment_is_rejected_without_touching_target() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "victim-link")?;
    let file = segment_file(dir.path(), conversation, segment);
    let external = dir.path().join("external.txt");
    std::fs::write(&external, "external data")?;
    std::fs::remove_file(&file)?;
    std::os::unix::fs::symlink(&external, &file)?;
    let error = store
        .get(conversation, &wait())
        .expect_err("symlink segment");
    assert!(matches!(
        error,
        StoreError::Corrupt(_) | StoreError::Backend(_)
    ));
    assert_eq!(std::fs::read_to_string(&external)?, "external data");
    // Listing isolates it instead of failing the whole enumeration.
    let page = store.list(
        north_conversations::ConversationQuery {
            after: None,
            limit: common::page(10)?,
        },
        &wait(),
    )?;
    assert_eq!(page.entries.len(), 1);
    Ok(())
}

#[test]
#[cfg(unix)]
fn symlink_conversation_dir_is_rejected() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "victim-dir")?;
    let real_dir = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string());
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere)?;
    std::fs::write(elsewhere.join("keep.txt"), "keep")?;
    std::fs::remove_dir_all(&real_dir)?;
    std::os::unix::fs::symlink(&elsewhere, &real_dir)?;
    let error = store.get(conversation, &wait()).expect_err("symlink dir");
    assert!(matches!(
        error,
        StoreError::Corrupt(_) | StoreError::Backend(_)
    ));
    assert_eq!(std::fs::read_to_string(elsewhere.join("keep.txt"))?, "keep");
    Ok(())
}

#[test]
#[cfg(unix)]
fn delete_does_not_follow_symlink_inside_conversation() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "delete-link")?;
    let external = dir.path().join("external-keep.txt");
    std::fs::write(&external, "keep me")?;
    let link = dir
        .path()
        .join("plugin/data")
        .join(conversation.to_string())
        .join("linked.txt");
    std::os::unix::fs::symlink(&external, &link)?;
    let writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    store.delete(writer, &wait())?;
    assert_eq!(std::fs::read_to_string(&external)?, "keep me");
    assert!(
        !dir.path()
            .join("plugin/data")
            .join(conversation.to_string())
            .exists()
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn special_file_segment_is_rejected() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "fifo")?;
    let file = segment_file(dir.path(), conversation, segment);
    std::fs::remove_file(&file)?;
    let status = std::process::Command::new("mkfifo").arg(&file).status()?;
    assert!(status.success());
    let error = store.get(conversation, &wait()).expect_err("fifo segment");
    assert!(matches!(
        error,
        StoreError::Corrupt(_) | StoreError::Backend(_)
    ));
    Ok(())
}

#[test]
#[cfg(unix)]
fn created_paths_are_private() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "modes")?;
    let plugin = dir.path().join("plugin");
    assert_eq!(mode(&plugin.join("data"))?, 0o700);
    assert_eq!(
        mode(&segment_file(dir.path(), conversation, segment))?,
        0o600
    );
    let writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    let lock = plugin
        .join("locks")
        .join(format!("{conversation}.writer.lock"));
    assert_eq!(mode(&lock)?, 0o600);
    drop(writer);
    Ok(())
}

#[test]
fn writer_from_another_backend_instance_is_invalid() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, _segment, _item, _op) = create_one(&store, "foreign")?;
    let other = store_at(&dir.path().join("plugin"))?;
    let foreign_writer = other
        .acquire_writer(conversation, &wait())?
        .expect("foreign writer");
    let mut foreign_writer = foreign_writer;
    let error = store
        .append(
            &mut foreign_writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(1),
                messages: vec![user("intruder")],
            },
            &wait(),
        )
        .expect_err("foreign writer");
    assert!(matches!(error, StoreError::InvalidWriter));
    // And the legitimate backend still works once the foreign writer drops.
    drop(foreign_writer);
    let mut writer = store
        .acquire_writer(conversation, &wait())?
        .expect("writer");
    store
        .append(
            &mut writer,
            AppendMessages {
                operation_id: OperationId::generate(),
                expected: ContentRevision::new(1),
                messages: vec![user("legitimate")],
            },
            &wait(),
        )
        .expect("legitimate append");
    let _ = InvalidInput::InvalidRevision;
    Ok(())
}

#[test]
fn invalid_identities_never_reach_paths() {
    assert!(ConversationId::from_str("not-a-uuid").is_err());
    assert!(SegmentId::from_str("../escape").is_err());
    assert!(SegmentId::from_str("").is_err());
}

use std::str::FromStr;
