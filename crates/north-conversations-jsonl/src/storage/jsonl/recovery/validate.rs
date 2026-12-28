//! Cross-record validation of one transaction group against segment state.

use super::scan::{CommitInfo, ScannedEntry, Tail};
use super::{MetadataDiff, first_metadata_valid, kind_shape_valid, metadata_diff};
use crate::model::{Commit, CommitKind, ConversationItem, ConversationRecord};
use crate::storage::jsonl::codec::commit_digest;
use north_conversations::{
    ContentRevision, ConversationId, ConversationMetadata, CorruptionReason, ItemId, OperationId,
    Revision, SegmentId, Sequence, StoreError,
};
use std::collections::HashSet;

/// Buffered uncommitted record with its exact stored line.
pub(crate) struct Buffered {
    pub record: ConversationRecord,
    pub line: Vec<u8>,
}

/// Accumulation state while scanning; converted to `SegmentScan` at the end.
pub(crate) struct Partial {
    pub first: Option<ConversationMetadata>,
    pub effective: Option<ConversationMetadata>,
    pub ids: HashSet<ItemId>,
    pub operations: Vec<CommitInfo>,
    pub revision: Revision,
    pub content_revision: ContentRevision,
    pub committed_len: u64,
    pub record_count: u64,
    pub tail: Tail,
    pub first_prefix_digest: Option<norte_core::Digest>,
    pub last_commit: Option<CommitInfo>,
}

pub(crate) fn corrupt(
    conversation: ConversationId,
    segment: SegmentId,
    sequence: Option<Sequence>,
    reason: CorruptionReason,
) -> StoreError {
    StoreError::Corrupt(north_conversations::ConversationIssue {
        conversation,
        segment: Some(segment),
        sequence,
        reason,
    })
}

pub(crate) const LEGACY_SCHEMA_VERSION_V2: u32 = 2;

pub(crate) fn check_schema(
    metadata: &ConversationMetadata,
    state: &Partial,
    conversation: ConversationId,
    segment: SegmentId,
    sequence: Sequence,
    group: &[Buffered],
) -> Result<(), StoreError> {
    let supported = metadata.schema_version == north_conversations::SCHEMA_VERSION
        || metadata.schema_version == LEGACY_SCHEMA_VERSION_V2;
    if supported {
        if let Some(first) = &state.first
            && first.schema_version != metadata.schema_version
        {
            return Err(corrupt(
                conversation,
                segment,
                Some(sequence),
                CorruptionReason::InvalidMetadata,
            ));
        }
        return Ok(());
    }
    if state.first.is_none() && group.is_empty() && state.operations.is_empty() {
        return Err(StoreError::UnsupportedFormat {
            version: metadata.schema_version,
        });
    }
    Err(corrupt(
        conversation,
        segment,
        Some(sequence),
        CorruptionReason::InvalidMetadata,
    ))
}

#[allow(
    clippy::too_many_arguments,
    reason = "group application needs the full scan context in one call"
)]
#[allow(
    clippy::too_many_lines,
    reason = "kind-specific group validation is one cohesive pass over the group"
)]
pub(crate) fn apply_commit(
    state: &mut Partial,
    conversation: ConversationId,
    segment: SegmentId,
    closed: &mut bool,
    group: &mut crate::storage::jsonl::recovery::GroupState,
    operation_ids: &mut HashSet<OperationId>,
    commit_record: &ConversationRecord,
    commit: &Commit,
    offset: u64,
    max_segment_records: u64,
    handler: &mut Option<&mut dyn FnMut(ScannedEntry) -> Result<(), StoreError>>,
) -> Result<(), StoreError> {
    let sequence = commit_record.sequence;
    let bad = |reason: CorruptionReason| corrupt(conversation, segment, Some(sequence), reason);
    if commit.record_count.get() != u64::try_from(group.records.len()).unwrap_or(u64::MAX) {
        return Err(bad(CorruptionReason::InvalidRecordCount));
    }
    let prospective_records = state
        .record_count
        .checked_add(u64::try_from(group.records.len()).unwrap_or(u64::MAX))
        .and_then(|count| count.checked_add(1));
    if prospective_records.is_none_or(|total| total > max_segment_records) {
        return Err(bad(CorruptionReason::InvalidRecordCount));
    }
    if operation_ids.contains(&commit.operation_id) {
        return Err(bad(CorruptionReason::DuplicateIdentity));
    }
    let items: Vec<ConversationItem> = group
        .records
        .iter()
        .map(|b| b.record.data.clone())
        .collect();
    kind_shape_valid(&commit.kind, &items).map_err(bad)?;
    let is_first = state.operations.is_empty();
    super::validate_revisions(state, commit, is_first).map_err(bad)?;
    let group_lines: Vec<Vec<u8>> = group.records.iter().map(|b| b.line.clone()).collect();
    let expected_digest = commit_digest(
        conversation,
        segment,
        commit_record.id,
        sequence,
        commit,
        &group_lines,
    )?;
    if expected_digest != commit.digest {
        return Err(bad(CorruptionReason::DigestMismatch));
    }
    // Metadata semantics per kind.
    let mut new_effective: Option<ConversationMetadata> = None;
    match &commit.kind {
        CommitKind::Create | CommitKind::Seed { .. } => {
            if !is_first {
                return Err(bad(CorruptionReason::InvalidTransition));
            }
            let metadata = crate::storage::jsonl::recovery::group_first_metadata(&group.records)
                .ok_or_else(|| bad(CorruptionReason::MissingMetadata))?;
            first_metadata_valid(metadata, conversation, segment).map_err(bad)?;
            if let CommitKind::Seed { predecessor } = commit.kind {
                if metadata.previous != Some(predecessor) {
                    return Err(bad(CorruptionReason::InvalidPrevious));
                }
                if let north_conversations::SegmentOrigin::Compaction {
                    content_revision, ..
                } = metadata.origin
                    && content_revision != commit.content_revision
                {
                    return Err(bad(CorruptionReason::InvalidTransition));
                }
            }
            state.first = Some(metadata.clone());
            new_effective = Some(metadata.clone());
        }
        CommitKind::Append => {
            if is_first {
                return Err(bad(CorruptionReason::InvalidTransition));
            }
        }
        CommitKind::Rename => {
            if is_first {
                return Err(bad(CorruptionReason::InvalidTransition));
            }
            let metadata = crate::storage::jsonl::recovery::group_first_metadata(&group.records)
                .ok_or_else(|| bad(CorruptionReason::InvalidMetadata))?;
            let effective = state
                .effective
                .clone()
                .ok_or_else(|| bad(CorruptionReason::MissingMetadata))?;
            if metadata_diff(&effective, metadata) != MetadataDiff::NameOnly {
                return Err(bad(CorruptionReason::InvalidMetadata));
            }
            new_effective = Some(metadata.clone());
        }
        CommitKind::Transition { successor, .. } => {
            if is_first {
                return Err(bad(CorruptionReason::InvalidTransition));
            }
            let metadata = crate::storage::jsonl::recovery::group_first_metadata(&group.records)
                .ok_or_else(|| bad(CorruptionReason::InvalidMetadata))?;
            let effective = state
                .effective
                .clone()
                .ok_or_else(|| bad(CorruptionReason::MissingMetadata))?;
            if effective.next.is_some()
                || metadata_diff(&effective, metadata) != MetadataDiff::NextOnly
            {
                return Err(bad(CorruptionReason::InvalidMetadata));
            }
            if metadata.next != Some(*successor) || *successor == segment {
                return Err(bad(CorruptionReason::InvalidTransition));
            }
            new_effective = Some(metadata.clone());
            *closed = true;
        }
    }
    if let Some(metadata) = new_effective {
        state.effective = Some(metadata);
    }
    for buffered in group.records.drain(..) {
        state.ids.insert(buffered.record.id);
        let content = match buffered.record.data.clone() {
            ConversationItem::Message {
                message,
                provenance,
                evidence,
            } => Some((*message, provenance, evidence)),
            _ => None,
        };
        if let Some((message, provenance, evidence)) = content {
            let entry = ScannedEntry {
                item_id: buffered.record.id,
                sequence: buffered.record.sequence,
                message,
                provenance,
                evidence,
                byte_len: buffered.line.len(),
            };
            if let Some(on_message) = handler.as_deref_mut() {
                on_message(entry)?;
            }
        }
    }
    group.ids.clear();
    state.ids.insert(commit_record.id);
    operation_ids.insert(commit.operation_id);
    let info = CommitInfo {
        sequence,
        digest: commit.digest,
        operation_id: commit.operation_id,
        request_digest: commit.request_digest,
        previous_revision: commit.previous_revision,
        revision: commit.revision,
        content_revision: commit.content_revision,
        committed_at: commit.committed_at,
        kind: commit.kind.clone(),
    };
    state.record_count = state
        .record_count
        .checked_add(commit.record_count.get())
        .and_then(|count| count.checked_add(1))
        .ok_or_else(|| bad(CorruptionReason::InvalidRecord))?;
    state.revision = commit.revision;
    state.content_revision = commit.content_revision;
    state.committed_len = offset;
    state.last_commit = Some(info.clone());
    state.operations.push(info);
    Ok(())
}
