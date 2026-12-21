//! Incremental reconstruction of one segment file.
//!
//! Lines are read one at a time under a size bound and hashed
//! incrementally; a transaction group becomes visible only when its valid
//! commit record has been processed. A recoverable uncommitted tail is
//! reported, never silently applied, and complete malformed lines are
//! corruption.

mod line;

use line::{LineEndOutcome, buffer_item, close_scan, empty_state, line_end, read_record};

use super::GroupState;
use super::validate::{Partial, apply_commit};
pub(crate) use super::{CommitInfo, ScannedEntry, SegmentScan, Tail};
use crate::config::StorageConfig;
use crate::storage::jsonl::filesystem::{BoundedLines, open_read};
use crate::{
    ConversationId, ConversationItem, CorruptionReason, OperationId, SegmentId, Sequence,
    StoreError,
};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;
use std::io::BufReader;
use std::path::Path;

fn corrupt(
    conversation: ConversationId,
    segment: SegmentId,
    sequence: Option<Sequence>,
    reason: CorruptionReason,
) -> StoreError {
    StoreError::Corrupt(crate::ConversationIssue {
        conversation,
        segment: Some(segment),
        sequence,
        reason,
    })
}

/// Scans one segment file without retaining message payloads.
pub(crate) fn scan_segment(
    path: &Path,
    conversation: ConversationId,
    segment: SegmentId,
    config: &StorageConfig,
) -> Result<SegmentScan, StoreError> {
    scan_segment_each(path, conversation, segment, config, None)
}

/// Scans one segment file, invoking `handler` for each committed message
/// in order without retaining unrelated payloads.
#[allow(
    clippy::too_many_arguments,
    reason = "one scan needs limits, mode, and callback together"
)]
pub(crate) fn scan_segment_each(
    path: &Path,
    conversation: ConversationId,
    segment: SegmentId,
    config: &StorageConfig,
    mut handler: Option<&mut dyn FnMut(ScannedEntry) -> Result<(), StoreError>>,
) -> Result<SegmentScan, StoreError> {
    let mut lines = begin_scan(path, conversation, segment, config)?;
    let max_transaction_bytes = config.max_transaction_bytes.get();
    let max_segment_records = config.max_segment_records.get();
    let mut state = empty_state();
    let mut closed = false;
    let mut group = GroupState::new();
    let mut operation_ids: HashSet<OperationId> = HashSet::new();
    let mut offset: u64 = 0;
    let mut expected = Sequence::ZERO;
    let mut prefix_hasher = Sha256::new();
    let mut prefix_done = false;

    while let Some((line, end)) = lines.next_line()? {
        let sequence = expected;
        if line_end(end, &state, conversation, segment, sequence)? == LineEndOutcome::Incomplete {
            state.tail = Tail::Recoverable {
                truncate_to: state.committed_len,
            };
            return finish(state, conversation, segment);
        }
        if closed {
            return Err(corrupt(
                conversation,
                segment,
                Some(sequence),
                CorruptionReason::InvalidTransition,
            ));
        }
        if !prefix_done {
            prefix_hasher.update(&line);
        }
        let record = read_record(&line, &state, &group.ids, expected, conversation, segment)?;
        expected = expected.incremented().map_err(|_| {
            corrupt(
                conversation,
                segment,
                Some(expected),
                CorruptionReason::InvalidSequence,
            )
        })?;
        offset = offset
            .checked_add(u64::try_from(line.len()).unwrap_or(u64::MAX))
            .ok_or_else(|| {
                corrupt(
                    conversation,
                    segment,
                    Some(expected),
                    CorruptionReason::InvalidRecord,
                )
            })?;

        match &record.data {
            ConversationItem::Commit(commit) => {
                // The commit line completes the group; no later group uses it.
                let _ = checked_push(
                    group.bytes,
                    line.len(),
                    max_transaction_bytes,
                    conversation,
                    segment,
                    sequence,
                )?;
                apply_commit(
                    &mut state,
                    conversation,
                    segment,
                    &mut closed,
                    &mut group,
                    &mut operation_ids,
                    &record,
                    commit,
                    offset,
                    max_segment_records,
                    &mut handler,
                )?;
                if !prefix_done {
                    state.first_prefix_digest = Some(crate::storage::jsonl::codec::digest_of(
                        prefix_hasher.clone(),
                    )?);
                    prefix_done = true;
                }
                group.bytes = 0;
            }
            ConversationItem::Metadata(_)
            | ConversationItem::Message(_)
            | ConversationItem::MessageWithEvidence(..) => {
                buffer_item(
                    record,
                    line,
                    &state,
                    &mut group,
                    max_transaction_bytes,
                    conversation,
                    segment,
                )?;
            }
        }
    }
    close_scan(state, &group, conversation, segment)
}

fn finish(
    state: Partial,
    conversation: ConversationId,
    segment: SegmentId,
) -> Result<SegmentScan, StoreError> {
    let (Some(first), Some(effective)) = (state.first, state.effective) else {
        return Err(corrupt(
            conversation,
            segment,
            None,
            CorruptionReason::MissingMetadata,
        ));
    };
    if state.last_commit.is_none() {
        return Err(corrupt(
            conversation,
            segment,
            None,
            CorruptionReason::MissingCommit,
        ));
    }
    Ok(SegmentScan {
        first_metadata: first,
        effective_metadata: effective,
        ids: state.ids,
        operations: state.operations,
        revision: state.revision,
        content_revision: state.content_revision,
        record_count: state.record_count,
        tail: state.tail,
        first_prefix_digest: state.first_prefix_digest,
        last_commit: state.last_commit,
    })
}

fn checked_push(
    current: usize,
    add: usize,
    max: usize,
    conversation: ConversationId,
    segment: SegmentId,
    sequence: Sequence,
) -> Result<usize, StoreError> {
    let next = current.checked_add(add).ok_or_else(|| {
        corrupt(
            conversation,
            segment,
            Some(sequence),
            CorruptionReason::InvalidRecord,
        )
    })?;
    if next > max {
        return Err(corrupt(
            conversation,
            segment,
            Some(sequence),
            CorruptionReason::InvalidRecord,
        ));
    }
    Ok(next)
}

/// Opens one segment file and initializes empty scan state.
fn begin_scan(
    path: &Path,
    conversation: ConversationId,
    segment: SegmentId,
    config: &StorageConfig,
) -> Result<BoundedLines, StoreError> {
    let file = open_read(path)
        .map_err(|_| corrupt(conversation, segment, None, CorruptionReason::Unreadable))?;
    Ok(BoundedLines {
        reader: BufReader::with_capacity(8192, file),
        max_record_bytes: config.max_record_bytes.get(),
    })
}
