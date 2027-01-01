//! Crash-safe, content-addressed, conversation-scoped artifact persistence under `artifacts/`.
//!
//! Layout per conversation:
//! - `<conversation_dir>/artifacts/<64-hex>` — immutable raw payload bytes
//! - `<conversation_dir>/artifacts/<64-hex>.meta.json` — verified metadata (commit marker)
//!
//! Writes stage temporary files in `staging/`, sync data, rename data into place,
//! then write/sync/rename metadata last so a crash before metadata rename leaves
//! an ignored orphan data file that is self-healed on retry.

use crate::storage::jsonl::artifacts_ops::{
    check_lowercase_blob_hex, is_active_for_read, path_present,
};
use crate::storage::jsonl::filesystem::{
    backend, create_exclusive, ensure_dir, ensure_plain_dir, ensure_plain_file, entry_names,
    open_read, rename_no_overwrite, sync_dir, write_and_sync,
};
use crate::storage::jsonl::layout::Layout;
use jiff::Timestamp;
use norte_core::BlobId;
use north_conversations::{
    ArtifactLimits, ArtifactRecord, ConversationArtifactMeta, ConversationId, ConversationIssue,
    CorruptionReason, InvalidInput, PutArtifact, ResourceLimit, StorageOperation, StoreError,
};
use std::io::Read;
use std::path::Path;

pub(super) fn corrupt(conversation: ConversationId, reason: CorruptionReason) -> StoreError {
    StoreError::Corrupt(ConversationIssue {
        conversation,
        segment: None,
        sequence: None,
        reason,
    })
}

pub(super) fn ensure_active_conversation(
    layout: &Layout,
    conversation: ConversationId,
) -> Result<(), StoreError> {
    if path_present(&layout.retired_marker(conversation))? {
        return Err(StoreError::RetiredConversation { conversation });
    }
    if !path_present(&layout.conversation_dir(conversation))? {
        return Err(StoreError::NotFound { conversation });
    }
    Ok(())
}

fn read_all_bounded(
    conversation: ConversationId,
    path: &Path,
    max_bytes: usize,
    overflow_reason: CorruptionReason,
) -> Result<Vec<u8>, StoreError> {
    let file = open_read(path)?;
    let mut out = Vec::new();
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    file.take(limit)
        .read_to_end(&mut out)
        .map_err(|error| backend(StorageOperation::Read, error))?;
    if out.len() > max_bytes {
        return Err(corrupt(conversation, overflow_reason));
    }
    Ok(out)
}

pub(super) fn read_verified_meta(
    conversation: ConversationId,
    path: &Path,
    expected_id: BlobId,
) -> Result<ConversationArtifactMeta, StoreError> {
    let raw = read_all_bounded(
        conversation,
        path,
        64 * 1024,
        CorruptionReason::InvalidMetadata,
    )?;
    let meta: ConversationArtifactMeta = serde_json::from_slice(&raw)
        .map_err(|_| corrupt(conversation, CorruptionReason::InvalidMetadata))?;
    if meta.id != expected_id || meta.conversation != conversation {
        return Err(corrupt(conversation, CorruptionReason::InvalidMetadata));
    }
    Ok(meta)
}

fn scan_artifact_usage(
    layout: &Layout,
    conversation: ConversationId,
    artifacts_dir: &Path,
) -> Result<(usize, usize), StoreError> {
    let mut count = 0usize;
    let mut total_bytes = 0usize;
    for name in entry_names(artifacts_dir)? {
        let Some(hex) = name.strip_suffix(".meta.json") else {
            continue;
        };
        let id = check_lowercase_blob_hex(conversation, hex)?;
        let meta = read_verified_meta(
            conversation,
            &layout.artifact_meta_file(conversation, &id),
            id,
        )?;
        let len = usize::try_from(meta.bytes).map_err(|_| StoreError::Overflow)?;
        count = count.checked_add(1).ok_or(StoreError::Overflow)?;
        total_bytes = total_bytes.checked_add(len).ok_or(StoreError::Overflow)?;
    }
    Ok((count, total_bytes))
}

pub(super) fn stage_write(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut file = create_exclusive(path)?;
    if let Err(err) = write_and_sync(&mut file, bytes) {
        let _ = std::fs::remove_file(path);
        return Err(err);
    }
    Ok(())
}

/// Persists one immutable artifact inside `<conversation_dir>/artifacts/` idempotently.
pub(crate) fn execute_put_artifact(
    layout: &Layout,
    limits: ArtifactLimits,
    request: PutArtifact,
) -> Result<ConversationArtifactMeta, StoreError> {
    let conversation = request.conversation;
    ensure_active_conversation(layout, conversation)?;
    if request.bytes.is_empty() {
        return Err(StoreError::InvalidInput(InvalidInput::EmptyArtifact));
    }
    if request.bytes.len() > limits.max_artifact_bytes {
        return Err(StoreError::LimitExceeded(ResourceLimit::ArtifactBytes));
    }
    let id = BlobId::of(&request.bytes);
    let artifacts_dir = layout.artifacts_dir(conversation);
    if !path_present(&artifacts_dir)? {
        ensure_dir(&artifacts_dir)?;
    }
    ensure_plain_dir(&artifacts_dir)?;
    sync_dir(&layout.conversation_dir(conversation))?;

    let data_path = layout.artifact_data_file(conversation, &id);
    let meta_path = layout.artifact_meta_file(conversation, &id);
    if path_present(&meta_path)? {
        let meta = read_verified_meta(conversation, &meta_path, id)?;
        if !path_present(&data_path)? {
            return Err(corrupt(conversation, CorruptionReason::Unreadable));
        }
        let max_len = usize::try_from(meta.bytes).map_err(|_| StoreError::Overflow)?;
        let existing = read_all_bounded(
            conversation,
            &data_path,
            max_len,
            CorruptionReason::DigestMismatch,
        )?;
        if u64::try_from(existing.len()).ok() != Some(meta.bytes) || BlobId::of(&existing) != id {
            return Err(corrupt(conversation, CorruptionReason::DigestMismatch));
        }
        return Ok(meta);
    }

    let (count, used_bytes) = scan_artifact_usage(layout, conversation, &artifacts_dir)?;
    if count >= limits.max_artifacts_per_conversation {
        return Err(StoreError::LimitExceeded(ResourceLimit::Artifacts));
    }
    let next_bytes = used_bytes
        .checked_add(request.bytes.len())
        .ok_or(StoreError::Overflow)?;
    if next_bytes > limits.max_conversation_artifact_bytes {
        return Err(StoreError::LimitExceeded(
            ResourceLimit::ConversationArtifactBytes,
        ));
    }

    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let data_tmp = layout.artifact_staging_file(conversation, &id, &nonce, ".data.tmp");
    let meta_tmp = layout.artifact_staging_file(conversation, &id, &nonce, ".meta.tmp");
    let meta = ConversationArtifactMeta {
        id,
        conversation,
        kind: request.kind,
        mime: request.mime,
        bytes: u64::try_from(request.bytes.len()).map_err(|_| StoreError::Overflow)?,
        name: request.name,
        stored_at: Timestamp::now(),
    };
    let meta_bytes = serde_json::to_vec(&meta)
        .map_err(|error| backend(StorageOperation::Write, std::io::Error::other(error)))?;

    stage_write(&data_tmp, &request.bytes)?;
    if let Err(error) = std::fs::rename(&data_tmp, &data_path) {
        let _ = std::fs::remove_file(&data_tmp);
        return Err(backend(StorageOperation::Rename, error));
    }
    sync_dir(&artifacts_dir)?;
    stage_write(&meta_tmp, &meta_bytes)?;
    if let Err(err) = rename_no_overwrite(&meta_tmp, &meta_path) {
        let _ = std::fs::remove_file(&meta_tmp);
        return Err(err);
    }
    sync_dir(&artifacts_dir)?;
    Ok(meta)
}

/// Reads and verifies one artifact strictly from `conversation/artifacts/`.
pub(crate) fn execute_get_artifact(
    layout: &Layout,
    conversation: ConversationId,
    id: BlobId,
) -> Result<Option<ArtifactRecord>, StoreError> {
    if !is_active_for_read(layout, conversation)? {
        return Ok(None);
    }
    let artifacts_dir = layout.artifacts_dir(conversation);
    if !path_present(&artifacts_dir)? {
        return Ok(None);
    }
    ensure_plain_dir(&artifacts_dir)?;
    let meta_path = layout.artifact_meta_file(conversation, &id);
    if !path_present(&meta_path)? {
        return Ok(None);
    }
    let meta = read_verified_meta(conversation, &meta_path, id)?;
    let data_path = layout.artifact_data_file(conversation, &id);
    if !path_present(&data_path)? {
        return Err(corrupt(conversation, CorruptionReason::Unreadable));
    }
    let max_len = usize::try_from(meta.bytes).map_err(|_| StoreError::Overflow)?;
    let bytes = read_all_bounded(
        conversation,
        &data_path,
        max_len,
        CorruptionReason::DigestMismatch,
    )?;
    if u64::try_from(bytes.len()).ok() != Some(meta.bytes) || BlobId::of(&bytes) != id {
        return Err(corrupt(conversation, CorruptionReason::DigestMismatch));
    }
    Ok(Some(ArtifactRecord { meta, bytes }))
}

/// Reads and validates artifact metadata without loading payload bytes.
pub(crate) fn execute_artifact_meta(
    layout: &Layout,
    conversation: ConversationId,
    id: BlobId,
) -> Result<Option<ConversationArtifactMeta>, StoreError> {
    if !is_active_for_read(layout, conversation)? {
        return Ok(None);
    }
    let artifacts_dir = layout.artifacts_dir(conversation);
    if !path_present(&artifacts_dir)? {
        return Ok(None);
    }
    ensure_plain_dir(&artifacts_dir)?;
    let meta_path = layout.artifact_meta_file(conversation, &id);
    if !path_present(&meta_path)? {
        return Ok(None);
    }
    let meta = read_verified_meta(conversation, &meta_path, id)?;
    let data_path = layout.artifact_data_file(conversation, &id);
    ensure_plain_file(&data_path)
        .map_err(|_| corrupt(conversation, CorruptionReason::Unreadable))?;
    let file_len = std::fs::symlink_metadata(&data_path)
        .map_err(|error| backend(StorageOperation::Open, error))?
        .len();
    if file_len != meta.bytes {
        return Err(corrupt(conversation, CorruptionReason::DigestMismatch));
    }
    Ok(Some(meta))
}
