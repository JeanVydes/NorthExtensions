//! Consistent reads through snapshots, and message resolution.

use crate::config::StorageConfig;
use crate::layout::Layout;
use crate::navigation::load_chain;
use crate::recovery::scan::{CommitInfo, SegmentScan, scan_segment};
use north_conversations::{
    ConversationId, ConversationInfo, ConversationSnapshot, ConversationVersion, InvalidInput,
    MessageEntry, MessagePage, MessageRef, ReadRequest, SegmentId, StoreError,
};

fn info_of(scan: &SegmentScan) -> Result<ConversationInfo, StoreError> {
    let last = scan
        .last_commit
        .as_ref()
        .ok_or(StoreError::InvalidInput(InvalidInput::InvalidRevision))?;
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
        .ok_or(StoreError::InvalidInput(InvalidInput::InvalidRevision))?;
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
        Ok(chain) => match chain.active() {
            Some(active) => Ok(Some(info_of(active)?)),
            None => Ok(None),
        },
        Err(StoreError::NotFound { .. }) => Ok(None),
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
        Ok(chain) => match chain.active() {
            Some(active) => Ok(Some(snapshot_of(id, active)?)),
            None => Ok(None),
        },
        Err(StoreError::NotFound { .. }) => Ok(None),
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
        Err(StoreError::NotFound { .. }) => Ok(None),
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
pub(crate) fn execute_read(
    layout: &Layout,
    config: &StorageConfig,
    request: &ReadRequest,
) -> Result<MessagePage, StoreError> {
    let chain = match load_chain(layout, config, request.snapshot.conversation_id) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. }) => return Err(StoreError::SnapshotUnavailable),
        Err(error) => return Err(error),
    };
    if chain.index_of(request.snapshot.segment_id).is_none() {
        return Err(StoreError::SnapshotUnavailable);
    }
    let path = layout.segment_file(
        request.snapshot.conversation_id,
        request.snapshot.segment_id,
    );
    let scan = scan_segment(
        &path,
        request.snapshot.conversation_id,
        request.snapshot.segment_id,
        config.max_record_bytes.get(),
        config.max_transaction_bytes.get(),
        crate::recovery::scan::ScanMode::Collect,
    )?;
    let Some(commit) = find_commit(&scan, &request.snapshot) else {
        return Err(StoreError::InvalidInput(InvalidInput::InconsistentSnapshot));
    };
    let version_ok = commit.revision == request.snapshot.version.revision
        && commit.content_revision == request.snapshot.version.content_revision;
    if !version_ok {
        return Err(StoreError::InvalidInput(InvalidInput::InconsistentSnapshot));
    }
    let through = request.snapshot.through;
    let after = request.after;
    let mut candidates: Vec<(MessageEntry, usize)> = Vec::new();
    for entry in &scan.entries {
        if entry.sequence > through {
            break;
        }
        if let Some(after_seq) = after
            && entry.sequence <= after_seq
        {
            continue;
        }
        candidates.push((
            MessageEntry {
                reference: MessageRef {
                    conversation_id: request.snapshot.conversation_id,
                    segment_id: request.snapshot.segment_id,
                    item_id: entry.item_id,
                },
                sequence: entry.sequence,
                message: entry.message.clone(),
            },
            entry.byte_len,
        ));
    }
    let mut entries: Vec<MessageEntry> = Vec::new();
    let mut page_bytes = 0_usize;
    let mut taken = 0_usize;
    for (entry, byte_len) in &candidates {
        let would_exceed = page_bytes
            .checked_add(*byte_len)
            .is_none_or(|total| total > config.max_transaction_bytes.get());
        if entries.len() >= request.limit.get() || (would_exceed && !entries.is_empty()) {
            break;
        }
        page_bytes = page_bytes.saturating_add(*byte_len);
        entries.push(entry.clone());
        taken = taken.saturating_add(1);
    }
    let more = taken < candidates.len();
    let next = if more {
        entries.last().map(|entry| entry.sequence)
    } else {
        None
    };
    Ok(MessagePage { entries, next })
}

/// Resolves one historical message reference.
pub(crate) fn execute_resolve(
    layout: &Layout,
    config: &StorageConfig,
    reference: MessageRef,
) -> Result<Option<MessageEntry>, StoreError> {
    let chain = match load_chain(layout, config, reference.conversation_id) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    if chain.index_of(reference.segment_id).is_none() {
        return Ok(None);
    }
    let path = layout.segment_file(reference.conversation_id, reference.segment_id);
    let scan = scan_segment(
        &path,
        reference.conversation_id,
        reference.segment_id,
        config.max_record_bytes.get(),
        config.max_transaction_bytes.get(),
        crate::recovery::scan::ScanMode::Collect,
    )?;
    Ok(scan
        .entries
        .into_iter()
        .find(|entry| entry.item_id == reference.item_id)
        .map(|entry| MessageEntry {
            reference,
            sequence: entry.sequence,
            message: entry.message,
        }))
}
