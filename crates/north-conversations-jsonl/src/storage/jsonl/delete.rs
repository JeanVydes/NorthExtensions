//! Durable deletion: retired marker first, then folder removal.

use crate::config::StorageConfig;
use crate::storage::jsonl::filesystem::{create_exclusive, remove_tree, sync_dir, sync_file};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::acquire_commit;
use north_conversations::{ConversationId, StoreError, Wait};
use std::io::Write;

/// Executes deletion of one conversation whose writer was just consumed.
pub(crate) fn execute_delete(
    layout: &Layout,
    _config: &StorageConfig,
    conversation: ConversationId,
    wait: &Wait,
) -> Result<(), StoreError> {
    let _guard = acquire_commit(&layout.commit_lock(conversation), wait)?;
    write_retired_marker(layout, conversation)?;
    let source = layout.conversation_dir(conversation);
    if !source.exists() {
        return Ok(());
    }
    let staging_target = layout.delete_staging(conversation);
    if staging_target.exists() && remove_tree(&staging_target).is_err() {
        return Err(StoreError::DeleteIncomplete { conversation });
    }
    if std::fs::rename(&source, &staging_target).is_err() {
        return Err(StoreError::DeleteIncomplete { conversation });
    }
    sync_dir(&layout.data())?;
    sync_dir(&layout.staging())?;
    if remove_tree(&staging_target).is_err() {
        return Err(StoreError::DeleteIncomplete { conversation });
    }
    sync_dir(&layout.staging())?;
    Ok(())
}

/// Durably records that an identity must never be recreated.
pub(crate) fn write_retired_marker(
    layout: &Layout,
    conversation: ConversationId,
) -> Result<(), StoreError> {
    let marker = layout.retired_marker(conversation);
    if marker.exists() {
        return Ok(());
    }
    let mut file = create_exclusive(&marker)?;
    file.write_all(conversation.to_string().as_bytes())
        .map_err(|error| {
            crate::storage::jsonl::filesystem::backend(
                north_conversations::StorageOperation::Write,
                error,
            )
        })?;
    sync_file(&file)?;
    sync_dir(&layout.retired())?;
    Ok(())
}
