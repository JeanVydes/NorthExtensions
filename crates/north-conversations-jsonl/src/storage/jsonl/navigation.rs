//! Resolution of the published segment chain from its validated root.
//!
//! The only head source is the committed `next` link walked from the root
//! segment; prepared but unreachable files never become the head.

use crate::config::StorageConfig;
use crate::model::CommitKind;
use crate::storage::jsonl::cache::FileStamp;
use crate::storage::jsonl::filesystem::ensure_plain_dir;
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::recovery::scan::{CommitInfo, SegmentScan, scan_segment};
use north_conversations::{ConversationId, CorruptionReason, SegmentId, StoreError};
use std::collections::HashSet;
use std::sync::Arc;

/// A fully validated published chain, root first, active last.
pub(crate) struct Chain {
    pub scans: Vec<Arc<SegmentScan>>,
}

impl Chain {
    /// The active (last) segment scan; chains always contain the root.
    pub(crate) fn active(&self) -> Option<&SegmentScan> {
        self.scans.last().map(Arc::as_ref)
    }

    /// Ids of all published segments in chain order.
    pub(crate) fn segment_ids(&self) -> Vec<SegmentId> {
        self.scans
            .iter()
            .map(|scan| scan.first_metadata.segment_id)
            .collect()
    }

    /// Index of one published segment, if reachable.
    pub(crate) fn index_of(&self, segment: SegmentId) -> Option<usize> {
        self.scans
            .iter()
            .position(|scan| scan.first_metadata.segment_id == segment)
    }

    /// Finds a committed operation anywhere in the published chain.
    pub(crate) fn find_operation(
        &self,
        operation: north_conversations::OperationId,
    ) -> Option<(usize, &CommitInfo)> {
        for (index, scan) in self.scans.iter().enumerate() {
            for info in &scan.operations {
                if info.operation_id == operation {
                    return Some((index, info));
                }
            }
        }
        None
    }
}

/// The active scan of a validated chain, which always contains its root.
pub(crate) fn require_active(
    chain: &Chain,
    conversation: ConversationId,
) -> Result<&SegmentScan, StoreError> {
    chain.active().ok_or_else(|| {
        corrupt(
            conversation,
            Some(SegmentId::root(conversation)),
            CorruptionReason::MissingMetadata,
        )
    })
}

fn corrupt(
    conversation: ConversationId,
    segment: Option<SegmentId>,
    reason: CorruptionReason,
) -> StoreError {
    StoreError::Corrupt(north_conversations::ConversationIssue {
        conversation,
        segment,
        sequence: None,
        reason,
    })
}

/// Loads and cross-validates the published chain of one conversation.
///
/// Returns `NotFound` when the conversation directory is absent.
pub(crate) fn load_chain(
    layout: &Layout,
    config: &StorageConfig,
    conversation: ConversationId,
) -> Result<Chain, StoreError> {
    if layout.retired_marker(conversation).exists() {
        return Err(StoreError::RetiredConversation { conversation });
    }
    let dir = layout.conversation_dir(conversation);
    if !dir.exists() {
        return Err(StoreError::NotFound { conversation });
    }
    ensure_plain_dir(&dir)
        .map_err(|_| corrupt(conversation, None, CorruptionReason::InvalidPath))?;
    check_unexpected_entries(layout, conversation, &dir)?;

    let mut scans: Vec<Arc<SegmentScan>> = Vec::new();
    let mut visited: HashSet<SegmentId> = HashSet::new();
    let mut current = SegmentId::root(conversation);
    let mut previous: Option<SegmentId> = None;
    let mut root_created_at: Option<jiff::Timestamp> = None;
    loop {
        if !visited.insert(current) {
            return Err(corrupt(
                conversation,
                Some(current),
                CorruptionReason::Cycle,
            ));
        }
        let path = layout.segment_file(conversation, current);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let reason = if previous.is_none() {
                    CorruptionReason::MissingMetadata
                } else {
                    CorruptionReason::MissingSuccessor
                };
                return Err(corrupt(conversation, Some(current), reason));
            }
            Err(_) => {
                return Err(corrupt(
                    conversation,
                    Some(current),
                    CorruptionReason::InvalidPath,
                ));
            }
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(corrupt(
                conversation,
                Some(current),
                CorruptionReason::InvalidPath,
            ));
        }
        let content_digest = crate::storage::jsonl::cache::file_digest(&path)?;
        let stamp = FileStamp {
            len: meta.len(),
            modified: meta.modified().ok(),
            content_digest,
        };
        let (scan, from_cache) =
            if let Some(cached) = layout.closed_cache().get(conversation, current, stamp) {
                (cached, true)
            } else {
                (
                    Arc::new(scan_segment(&path, conversation, current, config)?),
                    false,
                )
            };
        validate_link(
            conversation,
            current,
            previous,
            root_created_at,
            &scans,
            &scan,
        )?;
        if !from_cache && scan.effective_metadata.next.is_some() {
            layout
                .closed_cache()
                .insert(conversation, current, stamp, Arc::clone(&scan));
        }
        if root_created_at.is_none() {
            root_created_at = Some(scan.first_metadata.created_at);
        }
        if let Some(next) = scan.effective_metadata.next {
            if next == current {
                return Err(corrupt(
                    conversation,
                    Some(current),
                    CorruptionReason::Cycle,
                ));
            }
            previous = Some(current);
            current = next;
            scans.push(scan);
            continue;
        }
        scans.push(scan);
        break;
    }
    Ok(Chain { scans })
}

fn validate_link(
    conversation: ConversationId,
    current: SegmentId,
    previous: Option<SegmentId>,
    root_created_at: Option<jiff::Timestamp>,
    scans: &[Arc<SegmentScan>],
    scan: &SegmentScan,
) -> Result<(), StoreError> {
    let bad = |reason: CorruptionReason| corrupt(conversation, Some(current), reason);
    if scan.first_metadata.previous != previous {
        return Err(bad(CorruptionReason::InvalidPrevious));
    }
    if let Some(created) = root_created_at
        && scan.first_metadata.created_at != created
    {
        return Err(bad(CorruptionReason::InvalidMetadata));
    }
    if previous.is_none() {
        return Ok(());
    }
    // Cross-check the seed against the predecessor's transition commit.
    let Some(predecessor) = scans.last() else {
        return Err(bad(CorruptionReason::InvalidTransition));
    };
    let transition = predecessor
        .operations
        .iter()
        .rev()
        .find_map(|info| match &info.kind {
            CommitKind::Transition {
                successor,
                seed_digest,
            } if *successor == current => Some((info, *seed_digest)),
            _ => None,
        })
        .ok_or_else(|| bad(CorruptionReason::InvalidTransition))?;
    let seed = scan
        .operations
        .first()
        .ok_or_else(|| bad(CorruptionReason::MissingCommit))?;
    let seed_ok = matches!(&seed.kind, CommitKind::Seed { predecessor: p } if Some(*p) == previous)
        && seed.operation_id == transition.0.operation_id
        && seed.request_digest == transition.0.request_digest
        && seed.previous_revision == transition.0.previous_revision
        && seed.revision == transition.0.revision
        && seed.content_revision == transition.0.content_revision
        && seed.committed_at == transition.0.committed_at
        && scan.first_prefix_digest == Some(transition.1);
    if !seed_ok {
        return Err(bad(CorruptionReason::InvalidTransition));
    }
    Ok(())
}

fn check_unexpected_entries(
    layout: &Layout,
    conversation: ConversationId,
    dir: &std::path::Path,
) -> Result<(), StoreError> {
    let _ = layout;
    let names = crate::storage::jsonl::filesystem::entry_names(dir)?;
    for name in names {
        if name == "artifacts" {
            let artifacts_dir = dir.join(&name);
            crate::storage::jsonl::filesystem::ensure_plain_dir(&artifacts_dir)
                .map_err(|_| corrupt(conversation, None, CorruptionReason::UnexpectedFile))?;
            crate::storage::jsonl::artifacts_ops::check_artifacts_entries(
                conversation,
                &artifacts_dir,
            )?;
            continue;
        }
        let valid = name
            .strip_suffix(".jsonl")
            .is_some_and(|stem| SegmentId::from_str(stem).is_ok());
        if !valid {
            return Err(corrupt(
                conversation,
                None,
                CorruptionReason::UnexpectedFile,
            ));
        }
    }
    Ok(())
}

use std::str::FromStr;
