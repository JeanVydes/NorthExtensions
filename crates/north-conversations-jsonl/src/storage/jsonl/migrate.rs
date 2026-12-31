//! Explicit, crash-atomic v2-to-v3 migration for JSONL conversation segments.
//!
//! Legacy schema-v2 records lack `visibility` on extension provenance and are
//! always read fail-closed as [`north_conversations::ExtensionVisibility::Internal`].
//! Calling [`JsonlStore::migrate_v2_to_v3`] validates the full published chain,
//! rewrites segments in reverse (leaf-to-root) order propagating recomputed
//! `seed_digest` links, drops uncommitted trailing records, stages every
//! rewritten segment plus a fsynced manifest plan, and publishes atomically.

use super::JsonlStore;
use super::codec::{commit_digest, decode_line, digest_of, encode_record};
use super::filesystem::{
    BoundedLines, LineEnd, backend, create_exclusive, ensure_dir, open_read, sync_dir,
    write_and_sync,
};
use super::locking::acquire_commit;
use super::migrate_plan::{MigrationPlan, MigrationStep, apply_plan_locked, write_plan};
use super::navigation::load_chain;
use super::recovery::validate::LEGACY_SCHEMA_VERSION_V2;
use crate::model::{CommitKind, ConversationItem, ConversationRecord};
use norte_core::Digest;
use north_conversations::{
    ConversationId, CorruptionReason, ResourceLimit, SCHEMA_VERSION, SegmentId, StorageOperation,
    StoreError, Wait,
};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::io::{BufReader, ErrorKind};
use std::path::{Path, PathBuf};

struct RewrittenSegment {
    bytes: Vec<u8>,
    first_prefix_digest: Digest,
    changed: bool,
}

impl JsonlStore {
    /// Migrates all schema-v2 segment files of `conversation` atomically to schema v3.
    ///
    /// Validates the full published chain before touching disk, rewrites segments
    /// leaf-to-root so `CommitKind::Transition.seed_digest` tracks recomputed
    /// successor digests, drops uncommitted tails, and publishes through a
    /// fsynced staging manifest replayed on [`JsonlStore::open`].
    ///
    /// # Errors
    /// Returns [`StoreError`] on lock contention, missing/retired conversation,
    /// unexpected entries, unsupported format, corruption, limit overflow, or I/O error.
    pub fn migrate_v2_to_v3(
        &self,
        conversation: ConversationId,
        wait: &Wait,
    ) -> Result<bool, StoreError> {
        let _guard = acquire_commit(&self.layout.commit_lock(conversation), wait)?;
        let chain = load_chain(&self.layout, &self.config, conversation)?;
        let mut needs_migration = false;
        for scan in &chain.scans {
            let ver = scan.first_metadata.schema_version;
            if ver == LEGACY_SCHEMA_VERSION_V2 {
                needs_migration = true;
            } else if ver != SCHEMA_VERSION {
                return Err(StoreError::UnsupportedFormat { version: ver });
            }
        }
        if !needs_migration {
            return Ok(false);
        }

        ensure_dir(&self.layout.staging())?;
        let mut updated_seeds: HashMap<SegmentId, Digest> = HashMap::new();
        let mut staged: Vec<(MigrationStep, PathBuf)> = Vec::new();
        let dir = self.layout.conversation_dir(conversation);

        for scan in chain.scans.iter().rev() {
            let segment = scan.first_metadata.segment_id;
            let is_v2 = scan.first_metadata.schema_version == LEGACY_SCHEMA_VERSION_V2;
            let path = dir.join(format!("{segment}.jsonl"));
            let rewritten = match rewrite_segment(
                &path,
                conversation,
                segment,
                is_v2,
                self.config.max_record_bytes.get(),
                self.config.max_transaction_bytes.get(),
                &updated_seeds,
            ) {
                Ok(r) => r,
                Err(err) => {
                    cleanup_staged(&staged);
                    return Err(err);
                }
            };
            if rewritten.changed {
                updated_seeds.insert(segment, rewritten.first_prefix_digest);
                let staged_name = format!("migrate-{conversation}-{segment}.tmp");
                let target_name = format!("{segment}.jsonl");
                let staging_path = self.layout.staging().join(&staged_name);
                let _ = std::fs::remove_file(&staging_path);
                let write_res = create_exclusive(&staging_path).and_then(|mut tmp| {
                    let res = write_and_sync(&mut tmp, &rewritten.bytes);
                    drop(tmp);
                    res
                });
                if let Err(err) = write_res {
                    let _ = std::fs::remove_file(&staging_path);
                    cleanup_staged(&staged);
                    return Err(err);
                }
                staged.push((
                    MigrationStep {
                        staged_name,
                        target_name,
                    },
                    staging_path,
                ));
            }
        }

        if staged.is_empty() {
            return Ok(false);
        }
        if let Err(err) = sync_dir(&self.layout.staging()) {
            cleanup_staged(&staged);
            return Err(err);
        }
        let plan = MigrationPlan {
            conversation: conversation.to_string(),
            steps: staged.iter().map(|(step, _)| step.clone()).collect(),
        };
        if let Err(err) = write_plan(&self.layout, conversation, &plan) {
            cleanup_staged(&staged);
            return Err(err);
        }
        apply_plan_locked(&self.layout, conversation, &plan)?;
        Ok(true)
    }
}

fn cleanup_staged(staged: &[(MigrationStep, PathBuf)]) {
    for (_, path) in staged {
        let _ = std::fs::remove_file(path);
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "single streaming pass tracking commit-group buffering, seed propagation, and prefix digest"
)]
fn rewrite_segment(
    path: &Path,
    conversation: ConversationId,
    segment: SegmentId,
    is_v2: bool,
    max_record_bytes: usize,
    max_transaction_bytes: usize,
    updated_seeds: &HashMap<SegmentId, Digest>,
) -> Result<RewrittenSegment, StoreError> {
    let file = open_read(path)?;
    let mut lines = BoundedLines {
        reader: BufReader::with_capacity(8192, file),
        max_record_bytes,
    };
    let mut out = Vec::new();
    let mut group_out = Vec::new();
    let mut group_lines: Vec<Vec<u8>> = Vec::new();
    let mut prefix_hasher = Sha256::new();
    let mut prefix_done = false;
    let mut first_prefix_digest: Option<Digest> = None;
    let mut changed = is_v2;

    while let Some((raw, end)) = lines.next_line()? {
        if !matches!(end, LineEnd::Lf) {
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
                if is_v2 {
                    meta.schema_version = SCHEMA_VERSION;
                }
                let line = encode_bounded(&record, max_record_bytes)?;
                push_group_line(
                    &mut group_out,
                    &mut group_lines,
                    line,
                    max_transaction_bytes,
                )?;
            }
            ConversationItem::Message { .. } => {
                let line = encode_bounded(&record, max_record_bytes)?;
                push_group_line(
                    &mut group_out,
                    &mut group_lines,
                    line,
                    max_transaction_bytes,
                )?;
            }
            ConversationItem::Commit(commit) => {
                if let CommitKind::Transition {
                    successor,
                    seed_digest,
                } = &mut commit.kind
                    && let Some(new_seed) = updated_seeds.get(successor)
                    && *seed_digest != *new_seed
                {
                    *seed_digest = *new_seed;
                    changed = true;
                }
                if changed {
                    commit.digest = commit_digest(
                        conversation,
                        segment,
                        record.id,
                        record.sequence,
                        commit,
                        &group_lines,
                    )?;
                }
                let line = encode_bounded(&record, max_record_bytes)?;
                let group_bytes = group_out
                    .len()
                    .checked_add(line.len())
                    .ok_or(StoreError::LimitExceeded(ResourceLimit::TransactionBytes))?;
                if group_bytes > max_transaction_bytes {
                    return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
                }
                if !prefix_done {
                    for prev in &group_lines {
                        prefix_hasher.update(prev);
                    }
                    prefix_hasher.update(&line);
                    first_prefix_digest = Some(digest_of(prefix_hasher.clone())?);
                    prefix_done = true;
                }
                out.extend_from_slice(&group_out);
                out.extend_from_slice(&line);
                group_out.clear();
                group_lines.clear();
            }
        }
    }
    let first_prefix_digest = first_prefix_digest.ok_or_else(|| {
        StoreError::Corrupt(north_conversations::ConversationIssue {
            conversation,
            segment: Some(segment),
            sequence: None,
            reason: CorruptionReason::MissingCommit,
        })
    })?;
    Ok(RewrittenSegment {
        bytes: out,
        first_prefix_digest,
        changed,
    })
}

fn encode_bounded(
    record: &ConversationRecord,
    max_record_bytes: usize,
) -> Result<Vec<u8>, StoreError> {
    let line = encode_record(record).map_err(|_| {
        backend(
            StorageOperation::Write,
            std::io::Error::new(ErrorKind::InvalidData, "encode v3 record"),
        )
    })?;
    if line.len() > max_record_bytes {
        return Err(StoreError::LimitExceeded(ResourceLimit::RecordBytes));
    }
    Ok(line)
}

fn push_group_line(
    group_out: &mut Vec<u8>,
    group_lines: &mut Vec<Vec<u8>>,
    line: Vec<u8>,
    max_transaction_bytes: usize,
) -> Result<(), StoreError> {
    let next = group_out
        .len()
        .checked_add(line.len())
        .ok_or(StoreError::LimitExceeded(ResourceLimit::TransactionBytes))?;
    if next > max_transaction_bytes {
        return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
    }
    group_out.extend_from_slice(&line);
    group_lines.push(line);
    Ok(())
}
