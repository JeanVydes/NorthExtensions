//! Explicit, atomic v2-to-v3 migration for JSONL conversation segments.
//!
//! Legacy schema-v2 records lack `visibility` on extension provenance and are
//! always read fail-closed as [`north_conversations::ExtensionVisibility::Internal`].
//! Calling [`JsonlStore::migrate_v2_to_v3`] rewrites v2 segments atomically to
//! schema v3 with explicit `visibility: "internal"` and recomputed commit digests.

use super::JsonlStore;
use super::codec::{commit_digest, decode_line, encode_record};
use super::filesystem::{
    BoundedLines, LineEnd, backend, create_exclusive, ensure_dir, entry_names, open_read, sync_dir,
    write_and_sync,
};
use super::locking::acquire_commit;
use super::recovery::scan::scan_segment;
use super::recovery::validate::LEGACY_SCHEMA_VERSION_V2;
use crate::model::{ConversationItem, ConversationRecord};
use north_conversations::{
    ConversationId, CorruptionReason, SCHEMA_VERSION, SegmentId, StorageOperation, StoreError, Wait,
};
use std::io::{BufReader, ErrorKind};
use std::path::Path;
use std::str::FromStr;

impl JsonlStore {
    /// Migrates all schema-v2 segment files of `conversation` atomically to schema v3.
    ///
    /// Returns `Ok(true)` if at least one segment was rewritten from v2 to v3,
    /// or `Ok(false)` if all segments were already at v3. Never rewrites files
    /// that fail validation or use an unknown schema version.
    ///
    /// # Errors
    /// Returns [`StoreError`] on lock contention, missing conversation,
    /// unsupported format, corruption, or I/O failure.
    pub fn migrate_v2_to_v3(
        &self,
        conversation: ConversationId,
        wait: &Wait,
    ) -> Result<bool, StoreError> {
        let _guard = acquire_commit(&self.layout.commit_lock(conversation), wait)?;
        let dir = self.layout.conversation_dir(conversation);
        if !dir.exists() {
            return Err(StoreError::NotFound { conversation });
        }
        ensure_dir(&self.layout.staging())?;
        let mut migrated_any = false;
        for name in entry_names(&dir)? {
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let Ok(segment) = SegmentId::from_str(stem) else {
                continue;
            };
            let path = dir.join(&name);
            let scan = scan_segment(&path, conversation, segment, &self.config)?;
            if scan.first_metadata.schema_version == SCHEMA_VERSION {
                continue;
            }
            if scan.first_metadata.schema_version != LEGACY_SCHEMA_VERSION_V2 {
                return Err(StoreError::UnsupportedFormat {
                    version: scan.first_metadata.schema_version,
                });
            }
            let staging_path = self
                .layout
                .staging()
                .join(format!("migrate-{conversation}-{segment}.tmp"));
            let rewritten = rewrite_segment_v2_to_v3(
                &path,
                conversation,
                segment,
                self.config.max_record_bytes,
            )?;
            let _ = std::fs::remove_file(&staging_path);
            let mut tmp = create_exclusive(&staging_path)?;
            if let Err(err) = write_and_sync(&mut tmp, &rewritten) {
                drop(tmp);
                let _ = std::fs::remove_file(&staging_path);
                return Err(err);
            }
            drop(tmp);
            std::fs::rename(&staging_path, &path)
                .map_err(|err| backend(StorageOperation::Rename, err))?;
            sync_dir(&dir)?;
            sync_dir(&self.layout.staging())?;
            migrated_any = true;
        }
        if migrated_any {
            self.layout
                .closed_cache()
                .invalidate_conversation(conversation);
        }
        Ok(migrated_any)
    }
}

fn rewrite_segment_v2_to_v3(
    path: &Path,
    conversation: ConversationId,
    segment: SegmentId,
    max_record_bytes: std::num::NonZeroUsize,
) -> Result<Vec<u8>, StoreError> {
    let file = open_read(path)?;
    let mut lines = BoundedLines {
        reader: BufReader::with_capacity(8192, file),
        max_record_bytes: max_record_bytes.get(),
    };
    let mut out = Vec::new();
    let mut group_lines: Vec<Vec<u8>> = Vec::new();
    while let Some((raw, end)) = lines.next_line()? {
        if !matches!(end, LineEnd::Lf) {
            // Uncommitted partial tail is never migrated as committed history.
            break;
        }
        let stripped = raw.strip_suffix(b"\n").unwrap_or(&raw);
        let mut record: ConversationRecord = decode_line(stripped).map_err(|_| {
            StoreError::Corrupt(north_conversations::ConversationIssue {
                conversation,
                segment: Some(segment),
                sequence: None,
                reason: CorruptionReason::InvalidRecord,
            })
        })?;
        match &mut record.data {
            ConversationItem::Metadata(meta) => {
                meta.schema_version = SCHEMA_VERSION;
                let line = encode_record(&record).map_err(|_| {
                    backend(
                        StorageOperation::Write,
                        std::io::Error::new(ErrorKind::InvalidData, "encode metadata v3"),
                    )
                })?;
                out.extend_from_slice(&line);
                group_lines.push(line);
            }
            ConversationItem::Message { .. } => {
                // `encode_record` emits explicit `"visibility"` (Internal for legacy v2).
                let line = encode_record(&record).map_err(|_| {
                    backend(
                        StorageOperation::Write,
                        std::io::Error::new(ErrorKind::InvalidData, "encode message v3"),
                    )
                })?;
                out.extend_from_slice(&line);
                group_lines.push(line);
            }
            ConversationItem::Commit(commit) => {
                let digest = commit_digest(
                    conversation,
                    segment,
                    record.id,
                    record.sequence,
                    commit,
                    &group_lines,
                )?;
                commit.digest = digest;
                let line = encode_record(&record).map_err(|_| {
                    backend(
                        StorageOperation::Write,
                        std::io::Error::new(ErrorKind::InvalidData, "encode commit v3"),
                    )
                })?;
                out.extend_from_slice(&line);
                group_lines.clear();
            }
        }
    }
    Ok(out)
}
