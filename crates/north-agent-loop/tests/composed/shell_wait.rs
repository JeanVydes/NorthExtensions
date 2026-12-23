//! Causal wait helpers for composed `north-shell` witnesses.
//!
//! Observing a committed conversation message is not sufficient to know a
//! loop turn has released its active execution: the coordinator clears
//! `slot.active` later, during settlement and handoff, and authorized
//! submissions in between are correctly rejected. These waits require the
//! corresponding terminal settlement.

use super::support::R;
use north_conversations::{
    ConversationId, ConversationStore, MessageEntry, PageLimit, ReadRequest, StorageConfig, Wait,
    storage::jsonl::JsonlStore,
};
use north_extension_api::ExtensionId;
use north_extension_host::InstanceRoot;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

/// Waits until the startup consumer's admitted turn has terminally settled.
///
/// The consumer writes `startup-settled.txt` only after `await_execution`
/// returns for its startup submission, which happens after the coordinator
/// clears the conversation's active execution.
pub(super) async fn wait_for_startup_turn(instance: &InstanceRoot) -> R {
    let consumer = instance.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let marker = consumer.join("startup-settled.txt");
    for _ in 0..200 {
        if marker.is_file() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("startup consumer turn did not settle".into())
}

/// Waits until a shell completion note on `conversation` has been answered
/// by a model reply AND its notification turn has terminally settled.
///
/// Notification turns run with authority `None`, so RAEP-scoped queries
/// cannot observe their settlement; the loop-consumer fixture publishes the
/// settled `north.shell` note count (`note-settled.txt`) from its
/// in-process view of the same coordinator slot. This wait requires the
/// settled count to cover the note's ordinal among shell notes.
pub(super) async fn wait_for_shell_note(
    instance: &InstanceRoot,
    conversation: &str,
    needle: &str,
) -> R<bool> {
    let conv_dir = instance.extension_dir(&ExtensionId::new("north.conversations")?);
    let consumer = instance.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let settled_marker = consumer.join("note-settled.txt");
    let shell_ext =
        north_conversations::MessageProvenance::Extension(ExtensionId::new("north.shell")?);
    for _ in 0..200 {
        let entries = read_entries(&conv_dir, conversation)?;
        if let Some(pos) = entries
            .iter()
            .position(|e| e.provenance == shell_ext && e.message.text().contains(needle))
        {
            let ordinal = entries
                .iter()
                .take(pos.saturating_add(1))
                .filter(|e| e.provenance == shell_ext)
                .count();
            let settled = std::fs::read_to_string(&settled_marker)
                .ok()
                .and_then(|text| text.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let answered = entries
                .iter()
                .skip(pos.saturating_add(1))
                .any(|e| e.provenance == north_conversations::MessageProvenance::Model);
            if answered && settled >= ordinal {
                return Ok(true);
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(false)
}

pub(super) fn read_entries(root: &Path, conversation: &str) -> R<Vec<MessageEntry>> {
    let store = JsonlStore::open(root, StorageConfig::default())?;
    let wait = Wait::new(Duration::from_secs(5));
    let snapshot = store
        .head(ConversationId::from_str(conversation)?, &wait)?
        .ok_or("missing history")?;
    Ok(store
        .read(
            ReadRequest {
                snapshot,
                after: None,
                limit: PageLimit::new(256)?,
            },
            &wait,
        )?
        .entries)
}
