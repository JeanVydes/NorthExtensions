//! Cross-process locking with real auxiliary processes.
//!
//! The helper is this test binary re-invoked with `--conv-helper` arguments;
//! it is never an installed product binary.
#![cfg(feature = "jsonl")]

#[path = "common/mod.rs"]
mod common;

use common::{Check, create_one, read_all, store_at, temp_store, wait};
use north_conversations::{ContentRevision, ConversationId, ConversationStore, SegmentId};
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;

fn helper_args() -> Option<Vec<String>> {
    let args: Vec<String> = std::env::args().collect();
    let marker = args.iter().position(|arg| arg == "--conv-helper")?;
    Some(
        args.iter()
            .skip(marker.saturating_add(1))
            .cloned()
            .collect(),
    )
}

fn write_signal(dir: &Path, name: &str, text: &str) -> Check {
    std::fs::write(dir.join(name), text)?;
    Ok(())
}

fn wait_for_file(path: &Path) -> Check {
    let deadline = std::time::Instant::now()
        .checked_add(Duration::from_secs(20))
        .unwrap_or_else(std::time::Instant::now);
    while std::time::Instant::now() < deadline {
        if path.exists() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(format!("timed out waiting for {}", path.display()).into())
}

fn spawn_helper(
    role: &str,
    plugin: &Path,
    conversation: ConversationId,
    signal: &Path,
) -> Check<Child> {
    let exe = std::env::current_exe()?;
    let child = Command::new(exe)
        .args([
            "process_helper_entry",
            "--exact",
            "--",
            "--conv-helper",
            role,
            &plugin.to_string_lossy(),
            &conversation.to_string(),
            &signal.to_string_lossy(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(child)
}

/// Entry point for auxiliary processes; a no-op in the parent test run.
#[test]
fn process_helper_entry() -> Check {
    let Some(args) = helper_args() else {
        return Ok(());
    };
    let (role, plugin, conversation_text, signal_dir) = (
        args.first().expect("role"),
        args.get(1).expect("plugin"),
        args.get(2).expect("conversation"),
        args.get(3).expect("signal dir"),
    );
    let plugin_path = Path::new(plugin);
    let signal_path = Path::new(signal_dir);
    let conversation = ConversationId::from_str(conversation_text)?;
    let store = store_at(plugin_path)?;
    match role.as_str() {
        "hold" => {
            let _writer = store.acquire_writer(conversation, &wait())?.expect("held");
            write_signal(signal_path, "acquired.txt", "held")?;
            // Hold until killed by the parent; the OS releases the lock.
            let deadline = std::time::Instant::now()
                .checked_add(Duration::from_secs(120))
                .unwrap_or_else(std::time::Instant::now);
            while std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        "try-short" => {
            let result = store.acquire_writer(
                conversation,
                &north_conversations::Wait::new(Duration::from_millis(700)),
            );
            let text = match result {
                Ok(Some(_)) => "acquired",
                Ok(None) => "none",
                Err(north_conversations::StoreError::TimedOut) => "timeout",
                Err(_) => "error",
            };
            write_signal(signal_path, "result.txt", text)?;
        }
        "acquire-append" => {
            let mut writer = store
                .acquire_writer(conversation, &wait())?
                .expect("writer");
            let info = store.get(conversation, &wait())?.expect("info");
            let message = common::user("from second process");
            store.append(
                &mut writer,
                north_conversations::AppendMessages {
                    operation_id: north_conversations::OperationId::generate(),
                    expected: info.version.content_revision,
                    messages: vec![message],
                },
                &wait(),
            )?;
            write_signal(signal_path, "done.txt", "done")?;
        }
        "acquire-only" => {
            let _writer = store
                .acquire_writer(conversation, &wait())?
                .expect("writer");
            write_signal(signal_path, "acquired.txt", "held")?;
        }
        other => return Err(format!("unknown helper role {other}").into()),
    }
    let _ = ContentRevision::ZERO;
    Ok(())
}

use std::str::FromStr;

#[test]
fn writer_lock_is_exclusive_across_processes_and_released_on_kill() -> Check {
    let (dir, store) = temp_store()?;
    let (conversation, segment, _item, _op) = create_one(&store, "processes")?;
    let plugin = dir.path().join("plugin");
    let signal = dir.path().join("signal");
    std::fs::create_dir_all(&signal)?;
    drop(store);

    let mut holder = spawn_helper("hold", &plugin, conversation, &signal)?;
    wait_for_file(&signal.join("acquired.txt"))?;

    let mut contender = spawn_helper("try-short", &plugin, conversation, &signal)?;
    let status = contender.wait()?;
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(signal.join("result.txt"))?,
        "timeout"
    );

    holder.kill()?;
    let _ = holder.wait()?;

    let mut appender = spawn_helper("acquire-append", &plugin, conversation, &signal)?;
    let status = appender.wait()?;
    assert!(status.success());
    wait_for_file(&signal.join("done.txt"))?;

    let reopened = store_at(&plugin)?;
    let entries = read_all(&reopened, conversation, segment)?;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].message.text(), "from second process");
    let _ = SegmentId::root(conversation);
    Ok(())
}
