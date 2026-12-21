//! Consistent reads through snapshots, and message resolution.

use crate::config::StorageConfig;
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::navigation::{load_chain, require_active};
use crate::storage::jsonl::recovery::scan::{CommitInfo, SegmentScan};
use crate::{
    ConversationId, ConversationInfo, ConversationSnapshot, ConversationVersion, InvalidInput,
    MessageEntry, MessagePage, MessageRef, ReadRequest, SegmentId, StoreError,
};

fn missing_commit(scan: &SegmentScan) -> StoreError {
    StoreError::Corrupt(crate::ConversationIssue {
        conversation: scan.first_metadata.conversation_id,
        segment: Some(scan.first_metadata.segment_id),
        sequence: None,
        reason: crate::CorruptionReason::MissingCommit,
    })
}

fn info_of(scan: &SegmentScan) -> Result<ConversationInfo, StoreError> {
    let last = scan
        .last_commit
        .as_ref()
        .ok_or_else(|| missing_commit(scan))?;
    Ok(ConversationInfo {
        metadata: scan.effective_metadata.clone(),
        version: ConversationVersion {
            revision: scan.revision,
            content_revision: scan.content_revision,
        },
        updated_at: last.committed_at,
    })
}

fn snapshot_of(
    conversation: ConversationId,
    scan: &SegmentScan,
) -> Result<ConversationSnapshot, StoreError> {
    let last = scan
        .last_commit
        .as_ref()
        .ok_or_else(|| missing_commit(scan))?;
    Ok(ConversationSnapshot {
        conversation_id: conversation,
        segment_id: scan.first_metadata.segment_id,
        version: ConversationVersion {
            revision: scan.revision,
            content_revision: scan.content_revision,
        },
        through: last.sequence,
        commit_digest: last.digest,
    })
}

/// Active-segment information, or `None` when absent.
pub(crate) fn execute_get(
    layout: &Layout,
    config: &StorageConfig,
    id: ConversationId,
) -> Result<Option<ConversationInfo>, StoreError> {
    match load_chain(layout, config, id) {
        Ok(chain) => Ok(Some(info_of(require_active(&chain, id)?)?)),
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Snapshot of the active segment head.
pub(crate) fn execute_head(
    layout: &Layout,
    config: &StorageConfig,
    id: ConversationId,
) -> Result<Option<ConversationSnapshot>, StoreError> {
    match load_chain(layout, config, id) {
        Ok(chain) => Ok(Some(snapshot_of(id, require_active(&chain, id)?)?)),
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Snapshot of one published segment.
pub(crate) fn execute_snapshot(
    layout: &Layout,
    config: &StorageConfig,
    id: ConversationId,
    segment: SegmentId,
) -> Result<Option<ConversationSnapshot>, StoreError> {
    match load_chain(layout, config, id) {
        Ok(chain) => match chain.index_of(segment) {
            Some(index) => match chain.scans.get(index) {
                Some(scan) => Ok(Some(snapshot_of(id, scan)?)),
                None => Ok(None),
            },
            None => Ok(None),
        },
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Information of one published segment.
pub(crate) fn execute_segment_info(
    layout: &Layout,
    config: &StorageConfig,
    id: ConversationId,
    segment: SegmentId,
) -> Result<Option<ConversationInfo>, StoreError> {
    match load_chain(layout, config, id) {
        Ok(chain) => match chain.index_of(segment) {
            Some(index) => match chain.scans.get(index) {
                Some(scan) => Ok(Some(info_of(scan)?)),
                None => Ok(None),
            },
            None => Ok(None),
        },
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn find_commit<'a>(
    scan: &'a SegmentScan,
    snapshot: &ConversationSnapshot,
) -> Option<&'a CommitInfo> {
    scan.operations
        .iter()
        .find(|info| info.sequence == snapshot.through && info.digest == snapshot.commit_digest)
}

/// Reads one bounded page through a snapshot.
///
/// The segment is validated in one incremental pass, but only the
/// requested page is retained: messages outside the snapshot range,
/// before the resume point, or beyond the page bounds are streamed past.
pub(crate) fn execute_read(
    layout: &Layout,
    config: &StorageConfig,
    request: &ReadRequest,
) -> Result<MessagePage, StoreError> {
    let chain = match load_chain(layout, config, request.snapshot.conversation_id) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => {
            return Err(StoreError::SnapshotUnavailable);
        }
        Err(error) => return Err(error),
    };
    if chain.index_of(request.snapshot.segment_id).is_none() {
        return Err(StoreError::SnapshotUnavailable);
    }
    let path = layout.segment_file(
        request.snapshot.conversation_id,
        request.snapshot.segment_id,
    );
    let through = request.snapshot.through;
    let after = request.after;
    let limit = request.limit.get();
    let budget = config.max_transaction_bytes.get();
    let conversation = request.snapshot.conversation_id;
    let segment = request.snapshot.segment_id;
    let mut entries: Vec<MessageEntry> = Vec::new();
    let mut page_bytes = 0_usize;
    let mut overflow = false;
    let scan = {
        let mut on_entry =
            |entry: crate::storage::jsonl::recovery::scan::ScannedEntry| -> Result<(), StoreError> {
                if entry.sequence > through {
                    return Ok(());
                }
                if let Some(after_seq) = after
                    && entry.sequence <= after_seq
                {
                    return Ok(());
                }
                if overflow {
                    // The page already ended: later messages are scanned only
                    // to validate stored history, never collected. This keeps
                    // every page a contiguous prefix of the eligible range.
                    return Ok(());
                }
                let fits_count = entries.len() < limit;
                let fits_bytes = entries.is_empty()
                    || page_bytes
                        .checked_add(entry.byte_len)
                        .is_some_and(|total| total <= budget);
                if fits_count && fits_bytes {
                    page_bytes = page_bytes.saturating_add(entry.byte_len);
                    entries.push(MessageEntry {
                        reference: MessageRef {
                            conversation_id: conversation,
                            segment_id: segment,
                            item_id: entry.item_id,
                        },
                        sequence: entry.sequence,
                        message: entry.message,
                        provenance: entry.provenance,
                        evidence: entry.evidence,
                    });
                } else {
                    overflow = true;
                }
                Ok(())
            };
        crate::storage::jsonl::recovery::scan::scan_segment_each(
            &path,
            conversation,
            segment,
            config,
            Some(&mut on_entry),
        )?
    };
    let Some(commit) = find_commit(&scan, &request.snapshot) else {
        return Err(StoreError::InvalidInput(InvalidInput::InconsistentSnapshot));
    };
    let version_ok = commit.revision == request.snapshot.version.revision
        && commit.content_revision == request.snapshot.version.content_revision;
    if !version_ok {
        return Err(StoreError::InvalidInput(InvalidInput::InconsistentSnapshot));
    }
    let next = if overflow {
        entries.last().map(|entry| entry.sequence)
    } else {
        None
    };
    Ok(MessagePage { entries, next })
}

/// Resolves one historical message reference without retaining
/// unrelated message payloads; the segment is still fully validated.
pub(crate) fn execute_resolve(
    layout: &Layout,
    config: &StorageConfig,
    reference: MessageRef,
) -> Result<Option<MessageEntry>, StoreError> {
    let chain = match load_chain(layout, config, reference.conversation_id) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if chain.index_of(reference.segment_id).is_none() {
        return Ok(None);
    }
    let path = layout.segment_file(reference.conversation_id, reference.segment_id);
    let mut found: Option<MessageEntry> = None;
    {
        let mut on_entry =
            |entry: crate::storage::jsonl::recovery::scan::ScannedEntry| -> Result<(), StoreError> {
                if found.is_none() && entry.item_id == reference.item_id {
                    found = Some(MessageEntry {
                        reference,
                        sequence: entry.sequence,
                        message: entry.message,
                        provenance: entry.provenance,
                        evidence: entry.evidence,
                    });
                }
                Ok(())
            };
        crate::storage::jsonl::recovery::scan::scan_segment_each(
            &path,
            reference.conversation_id,
            reference.segment_id,
            config,
            Some(&mut on_entry),
        )?;
    }
    Ok(found)
}
