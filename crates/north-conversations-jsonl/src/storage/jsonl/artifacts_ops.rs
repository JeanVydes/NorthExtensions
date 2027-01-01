//! Listing, deletion, fork copying, and directory validation for conversation `artifacts/`.

use crate::storage::jsonl::artifacts::{
    corrupt, execute_get_artifact, read_verified_meta, stage_write,
};
use crate::storage::jsonl::filesystem::{
    backend, ensure_dir, ensure_plain_dir, ensure_plain_file, entry_names, sync_dir,
};
use crate::storage::jsonl::layout::Layout;
use norte_core::BlobId;
use north_conversations::{
    ConversationArtifactMeta, ConversationId, CorruptionReason, StorageOperation, StoreError,
};
use std::path::Path;
use std::str::FromStr;

pub(super) fn path_present(path: &Path) -> Result<bool, StoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(backend(StorageOperation::Open, error)),
    }
}

pub(super) fn check_lowercase_blob_hex(
    conversation: ConversationId,
    hex: &str,
) -> Result<BlobId, StoreError> {
    let valid = hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid {
        return Err(corrupt(conversation, CorruptionReason::UnexpectedFile));
    }
    BlobId::from_str(hex).map_err(|_| corrupt(conversation, CorruptionReason::UnexpectedFile))
}

pub(super) fn is_active_for_read(
    layout: &Layout,
    conversation: ConversationId,
) -> Result<bool, StoreError> {
    Ok(!path_present(&layout.retired_marker(conversation))?
        && path_present(&layout.conversation_dir(conversation))?)
}

/// Validates every entry inside `<conversation_dir>/artifacts/`: plain files
/// named `<64 lowercase hex>` or `<64 lowercase hex>.meta.json` only.
pub(crate) fn check_artifacts_entries(
    conversation: ConversationId,
    artifacts_dir: &Path,
) -> Result<(), StoreError> {
    for name in entry_names(artifacts_dir)? {
        let path = artifacts_dir.join(&name);
        ensure_plain_file(&path)
            .map_err(|_| corrupt(conversation, CorruptionReason::UnexpectedFile))?;
        let hex = name.strip_suffix(".meta.json").unwrap_or(&name);
        let _ = check_lowercase_blob_hex(conversation, hex)?;
    }
    Ok(())
}

/// Lists all committed artifacts in `conversation`, sorted deterministically by digest hex.
pub(crate) fn execute_list_artifacts(
    layout: &Layout,
    conversation: ConversationId,
) -> Result<Vec<ConversationArtifactMeta>, StoreError> {
    if !is_active_for_read(layout, conversation)? {
        return Ok(Vec::new());
    }
    let artifacts_dir = layout.artifacts_dir(conversation);
    if !path_present(&artifacts_dir)? {
        return Ok(Vec::new());
    }
    ensure_plain_dir(&artifacts_dir)?;
    let mut entries = Vec::new();
    for name in entry_names(&artifacts_dir)? {
        let Some(hex) = name.strip_suffix(".meta.json") else {
            continue;
        };
        let id = check_lowercase_blob_hex(conversation, hex)?;
        let meta = read_verified_meta(
            conversation,
            &layout.artifact_meta_file(conversation, &id),
            id,
        )?;
        let data_path = layout.artifact_data_file(conversation, &id);
        ensure_plain_file(&data_path)
            .map_err(|_| corrupt(conversation, CorruptionReason::Unreadable))?;
        entries.push(meta);
    }
    entries.sort_by_key(|m| m.id.to_hex());
    Ok(entries)
}

/// Deletes one artifact from `conversation/artifacts/` (meta commit marker first,
/// directory synced before removing bytes so a crash can never leave a committed
/// `.meta.json` pointing at deleted data).
pub(crate) fn execute_delete_artifact(
    layout: &Layout,
    conversation: ConversationId,
    id: BlobId,
) -> Result<bool, StoreError> {
    if !is_active_for_read(layout, conversation)? {
        return Ok(false);
    }
    let artifacts_dir = layout.artifacts_dir(conversation);
    if !path_present(&artifacts_dir)? {
        return Ok(false);
    }
    ensure_plain_dir(&artifacts_dir)?;
    let meta_path = layout.artifact_meta_file(conversation, &id);
    if !path_present(&meta_path)? {
        return Ok(false);
    }
    ensure_plain_file(&meta_path)
        .map_err(|_| corrupt(conversation, CorruptionReason::UnexpectedFile))?;
    let data_path = layout.artifact_data_file(conversation, &id);
    let has_data = path_present(&data_path)?;
    if has_data {
        ensure_plain_file(&data_path)
            .map_err(|_| corrupt(conversation, CorruptionReason::UnexpectedFile))?;
    }
    std::fs::remove_file(&meta_path).map_err(|error| backend(StorageOperation::Remove, error))?;
    sync_dir(&artifacts_dir)?;
    if has_data {
        std::fs::remove_file(&data_path)
            .map_err(|error| backend(StorageOperation::Remove, error))?;
        sync_dir(&artifacts_dir)?;
    }
    Ok(true)
}

/// Copies all committed artifacts from `source` into `staged_dir/artifacts`,
/// re-verifying every digest and rewriting `meta.conversation` to `destination`
/// so a forked conversation owns an independent copy of its artifacts.
pub(crate) fn copy_artifacts_into_staged(
    layout: &Layout,
    source: ConversationId,
    destination: ConversationId,
    staged_dir: &Path,
) -> Result<(), StoreError> {
    let source_dir = layout.artifacts_dir(source);
    if !path_present(&source_dir)? {
        return Ok(());
    }
    ensure_plain_dir(&source_dir)?;
    let metas = execute_list_artifacts(layout, source)?;
    if metas.is_empty() {
        return Ok(());
    }
    let dest_dir = staged_dir.join("artifacts");
    ensure_dir(&dest_dir)?;
    ensure_plain_dir(&dest_dir)?;
    for meta in metas {
        let Some(record) = execute_get_artifact(layout, source, meta.id)? else {
            return Err(corrupt(source, CorruptionReason::Unreadable));
        };
        let mut updated = record.meta;
        updated.conversation = destination;
        let meta_bytes = serde_json::to_vec(&updated)
            .map_err(|error| backend(StorageOperation::Write, std::io::Error::other(error)))?;
        stage_write(&dest_dir.join(updated.id.to_hex()), &record.bytes)?;
        stage_write(
            &dest_dir.join(format!("{}.meta.json", updated.id.to_hex())),
            &meta_bytes,
        )?;
    }
    sync_dir(&dest_dir)?;
    sync_dir(staged_dir)?;
    Ok(())
}
