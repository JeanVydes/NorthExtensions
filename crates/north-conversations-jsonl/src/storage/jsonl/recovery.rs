//! Recovery of segment files and the plugin directory.
//!
//! Scanning distinguishes committed state, a recoverable uncommitted tail,
//! and corruption. Directory recovery only completes recorded deletions.

pub(crate) mod rules;
pub(crate) mod scan;
pub(crate) mod validate;

use crate::model::{CommitKind, ConversationItem};
use norte_core::Digest;
use north_conversations::{
    ContentRevision, ConversationId, ConversationMetadata, ItemId, OperationId, Revision,
    SegmentId, Sequence,
};
use std::collections::HashSet;

/// Whether two metadata values differ in any field other than the allowed ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MetadataDiff {
    /// Identical.
    None,
    /// Only `name` differs.
    NameOnly,
    /// Only `next` differs.
    NextOnly,
    /// An immutable field differs.
    Immutable,
}

/// Classifies the difference between an effective metadata and its successor.
pub(crate) fn metadata_diff(
    before: &ConversationMetadata,
    after: &ConversationMetadata,
) -> MetadataDiff {
    let immutable_same = before.schema_version == after.schema_version
        && before.conversation_id == after.conversation_id
        && before.segment_id == after.segment_id
        && before.created_at == after.created_at
        && before.segment_created_at == after.segment_created_at
        && before.previous == after.previous
        && before.origin == after.origin;
    if !immutable_same {
        return MetadataDiff::Immutable;
    }
    let name_same = before.name == after.name;
    let next_same = before.next == after.next;
    match (name_same, next_same) {
        (true, true) => MetadataDiff::None,
        (false, true) => MetadataDiff::NameOnly,
        (true, false) => MetadataDiff::NextOnly,
        (false, false) => MetadataDiff::Immutable,
    }
}

/// Validates first-segment metadata against its expected identity.
pub(crate) fn first_metadata_valid(
    metadata: &ConversationMetadata,
    conversation: ConversationId,
    segment: SegmentId,
) -> Result<(), north_conversations::CorruptionReason> {
    use north_conversations::{CorruptionReason, SegmentOrigin};
    if metadata.conversation_id != conversation || metadata.segment_id != segment {
        return Err(CorruptionReason::ForeignSegment);
    }
    if metadata.next.is_some() {
        return Err(CorruptionReason::InvalidMetadata);
    }
    let is_root = segment == SegmentId::root(conversation);
    if is_root {
        if metadata.previous.is_some() {
            return Err(CorruptionReason::InvalidPrevious);
        }
        match metadata.origin {
            SegmentOrigin::Original | SegmentOrigin::Fork { .. } => Ok(()),
            _ => Err(CorruptionReason::InvalidMetadata),
        }
    } else {
        let previous = metadata.previous.ok_or(CorruptionReason::InvalidPrevious)?;
        match &metadata.origin {
            SegmentOrigin::Compaction { source, .. } if *source == previous => Ok(()),
            SegmentOrigin::Revert { .. } => Ok(()),
            _ => Err(CorruptionReason::InvalidTransition),
        }
    }
}

/// Whether a commit kind is structurally present in the group shape.
pub(crate) fn kind_shape_valid(
    kind: &CommitKind,
    items: &[ConversationItem],
) -> Result<(), north_conversations::CorruptionReason> {
    use north_conversations::CorruptionReason;
    let all_messages = items
        .iter()
        .all(|item| matches!(item, ConversationItem::Message { .. }));
    match kind {
        CommitKind::Create | CommitKind::Seed { .. } => {
            let first_ok = matches!(items.first(), Some(ConversationItem::Metadata(_)));
            let rest_ok = items
                .iter()
                .skip(1)
                .all(|item| matches!(item, ConversationItem::Message { .. }));
            if first_ok && rest_ok {
                Ok(())
            } else {
                Err(CorruptionReason::InvalidMetadata)
            }
        }
        CommitKind::Append => {
            if all_messages && !items.is_empty() {
                Ok(())
            } else {
                Err(CorruptionReason::InvalidItem)
            }
        }
        CommitKind::Rename | CommitKind::Transition { .. } => {
            if matches!(items, [ConversationItem::Metadata(_)]) {
                Ok(())
            } else {
                Err(CorruptionReason::InvalidRecordCount)
            }
        }
    }
}

/// One committed message with its physical size.
#[derive(Clone, Debug)]
pub(crate) struct ScannedEntry {
    pub item_id: ItemId,
    pub sequence: Sequence,
    pub message: norte_core::Message,
    pub provenance: north_conversations::MessageProvenance,
    pub evidence: north_conversations::MessageEvidence,
    pub byte_len: usize,
}

/// One committed transaction boundary.
#[derive(Clone, Debug)]
pub(crate) struct CommitInfo {
    pub sequence: Sequence,
    pub digest: Digest,
    pub operation_id: OperationId,
    pub request_digest: Digest,
    pub previous_revision: Revision,
    pub revision: Revision,
    pub content_revision: ContentRevision,
    pub committed_at: jiff::Timestamp,
    pub kind: CommitKind,
}

/// Uncommitted bytes after the last valid commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tail {
    /// File ends exactly at a commit.
    Clean,
    /// Valid-looking uncommitted tail; truncate to this offset to reuse.
    Recoverable { truncate_to: u64 },
}

/// Reconstructed committed state of one segment.
pub(crate) struct SegmentScan {
    pub first_metadata: ConversationMetadata,
    pub effective_metadata: ConversationMetadata,
    pub ids: HashSet<ItemId>,
    pub operations: Vec<CommitInfo>,
    pub revision: Revision,
    pub content_revision: ContentRevision,
    pub record_count: u64,
    pub tail: Tail,
    pub first_prefix_digest: Option<Digest>,
    pub last_commit: Option<CommitInfo>,
}

/// Current uncommitted transaction group during a scan.
pub(crate) struct GroupState {
    /// Buffered records with their exact lines.
    pub records: Vec<crate::storage::jsonl::recovery::validate::Buffered>,
    /// Identities already buffered in this group.
    pub ids: std::collections::HashSet<ItemId>,
    /// Total serialized bytes buffered in this group.
    pub bytes: usize,
}

impl GroupState {
    /// An empty group.
    pub(crate) fn new() -> Self {
        Self {
            records: Vec::new(),
            ids: std::collections::HashSet::new(),
            bytes: 0,
        }
    }
}

/// Completes deletions recorded by retired markers, best effort per
/// identity so one stuck deletion cannot block opening the whole backend.
/// Contended identities are left for the next open.
pub(crate) fn complete_retired(layout: &crate::storage::jsonl::layout::Layout) {
    let retired_dir = layout.retired();
    let Ok(names) = crate::storage::jsonl::filesystem::entry_names(&retired_dir) else {
        return;
    };
    for name in names {
        let Some(stem) = name.strip_suffix(".retired") else {
            continue;
        };
        let Ok(id) = north_conversations::ConversationId::from_str(stem) else {
            continue;
        };
        let staging_target = layout.delete_staging(id);
        let source = layout.conversation_dir(id);
        if !source.exists() && !staging_target.exists() {
            continue;
        }
        let wait = north_conversations::Wait::new(std::time::Duration::ZERO);
        let Ok(_guard) =
            crate::storage::jsonl::locking::acquire_commit(&layout.commit_lock(id), &wait)
        else {
            continue;
        };
        // Interrupted after the rename: only the deterministic staging
        // directory remains to remove.
        if staging_target.exists() {
            if crate::storage::jsonl::filesystem::remove_tree(&staging_target).is_ok() {
                let _ = crate::storage::jsonl::filesystem::sync_dir(&layout.staging());
            }
            continue;
        }
        // Interrupted before the rename: move, sync, then remove.
        if std::fs::rename(&source, &staging_target).is_err() {
            continue;
        }
        let _ = crate::storage::jsonl::filesystem::sync_dir(&layout.data());
        let _ = crate::storage::jsonl::filesystem::sync_dir(&layout.staging());
        if crate::storage::jsonl::filesystem::remove_tree(&staging_target).is_ok() {
            let _ = crate::storage::jsonl::filesystem::sync_dir(&layout.staging());
        }
    }
}

use std::str::FromStr;

pub(crate) use rules::{group_first_metadata, validate_revisions};
