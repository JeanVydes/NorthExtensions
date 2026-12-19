//! Incremental reconstruction of one segment file.
//!
//! Lines are read one at a time under a size bound and hashed
//! incrementally; a transaction group becomes visible only when its valid
//! commit record has been processed. A recoverable uncommitted tail is
//! reported, never silently applied, and complete malformed lines are
//! corruption.

use super::validate::{Buffered, Partial, apply_commit, check_schema};
pub(crate) use super::{CommitInfo, ScannedEntry, SegmentScan, Tail};
use crate::codec::{CodecError, decode_line};
use crate::filesystem::{BoundedLines, LineEnd, open_read};
use north_conversations::{
    ContentRevision, ConversationId, ConversationItem, CorruptionReason, ItemId, OperationId,
    Revision, SegmentId, Sequence, StoreError,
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
    StoreError::Corrupt(north_conversations::ConversationIssue {
        conversation,
        segment: Some(segment),
        sequence,
        reason,
    })
}

/// Whether a scan retains committed message payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanMode {
    /// Retain every committed message entry.
    Collect,
    /// Retain only identities, metadata, and commit boundaries.
    Summary,
}

/// Scans one segment file; `mode` controls retaining message payloads.
#[allow(
    clippy::too_many_lines,
    reason = "single-pass reconstruction keeps group and tail state together"
)]
pub(crate) fn scan_segment(
    path: &Path,
    conversation: ConversationId,
    segment: SegmentId,
    max_record_bytes: usize,
    max_transaction_bytes: usize,
    mode: ScanMode,
) -> Result<SegmentScan, StoreError> {
    let file = open_read(path)
        .map_err(|_| corrupt(conversation, segment, None, CorruptionReason::Unreadable))?;
    let mut lines = BoundedLines {
        reader: BufReader::with_capacity(8192, file),
        max_record_bytes,
    };
    let mut state = Partial {
        first: None,
        effective: None,
        entries: Vec::new(),
        ids: HashSet::new(),
        operations: Vec::new(),
        revision: Revision::ZERO,
        content_revision: ContentRevision::ZERO,
        committed_len: 0,
        record_count: 0,
        tail: Tail::Clean,
        first_prefix_digest: None,
        last_commit: None,
    };
    let mut closed = false;
    let mut group: Vec<Buffered> = Vec::new();
    let mut group_ids: HashSet<ItemId> = HashSet::new();
    let mut group_bytes: usize = 0;
    let mut operation_ids: HashSet<OperationId> = HashSet::new();
    let mut offset: u64 = 0;
    let mut expected = Sequence::ZERO;
    let mut prefix_hasher = Sha256::new();
    let mut prefix_done = false;

    while let Some((line, end)) = lines.next_line()? {
        let sequence = expected;
        match end {
            LineEnd::OversizeLf => {
                return Err(corrupt(
                    conversation,
                    segment,
                    Some(sequence),
                    CorruptionReason::InvalidRecord,
                ));
            }
            LineEnd::Eof | LineEnd::OversizeEof => {
                if state.last_commit.is_some() {
                    state.tail = Tail::Recoverable {
                        truncate_to: state.committed_len,
                    };
                    return finish(state, conversation, segment);
                }
                return Err(corrupt(
                    conversation,
                    segment,
                    Some(sequence),
                    CorruptionReason::MissingCommit,
                ));
            }
            LineEnd::Lf => {}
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
        let stripped = line.strip_suffix(b"\n").unwrap_or(&line);
        if std::str::from_utf8(stripped).is_err() {
            return Err(corrupt(
                conversation,
                segment,
                Some(sequence),
                CorruptionReason::InvalidUtf8,
            ));
        }
        let record = decode_line(stripped).map_err(|error| {
            corrupt(
                conversation,
                segment,
                Some(sequence),
                match error {
                    CodecError::InvalidMetadata => CorruptionReason::InvalidMetadata,
                    _ => CorruptionReason::InvalidRecord,
                },
            )
        })?;
        if record.sequence != expected {
            return Err(corrupt(
                conversation,
                segment,
                Some(sequence),
                CorruptionReason::InvalidSequence,
            ));
        }
        if state.ids.contains(&record.id) || group_ids.contains(&record.id) {
            return Err(corrupt(
                conversation,
                segment,
                Some(sequence),
                CorruptionReason::DuplicateIdentity,
            ));
        }
        expected = expected.incremented().map_err(|_| {
            corrupt(
                conversation,
                segment,
                Some(sequence),
                CorruptionReason::InvalidSequence,
            )
        })?;
        offset = offset
            .checked_add(u64::try_from(line.len()).unwrap_or(u64::MAX))
            .ok_or_else(|| {
                corrupt(
                    conversation,
                    segment,
                    Some(sequence),
                    CorruptionReason::InvalidRecord,
                )
            })?;

        match &record.data {
            ConversationItem::Commit(commit) => {
                apply_commit(
                    &mut state,
                    conversation,
                    segment,
                    &mut closed,
                    &mut group,
                    &mut group_ids,
                    &mut operation_ids,
                    &record,
                    commit,
                    offset,
                    mode,
                )?;
                if !prefix_done {
                    state.first_prefix_digest =
                        Some(crate::codec::digest_of(prefix_hasher.clone()));
                    prefix_done = true;
                }
                group_bytes = 0;
            }
            ConversationItem::Metadata(metadata) => {
                check_schema(metadata, &state, conversation, segment, sequence, &group)?;
                group_bytes = checked_push(
                    group_bytes,
                    line.len(),
                    max_transaction_bytes,
                    conversation,
                    segment,
                    sequence,
                )?;
                group_ids.insert(record.id);
                group.push(Buffered { record, line });
            }
            ConversationItem::Message(_) => {
                group_bytes = checked_push(
                    group_bytes,
                    line.len(),
                    max_transaction_bytes,
                    conversation,
                    segment,
                    sequence,
                )?;
                group_ids.insert(record.id);
                group.push(Buffered { record, line });
            }
        }
    }
    if !group.is_empty() && state.last_commit.is_some() {
        state.tail = Tail::Recoverable {
            truncate_to: state.committed_len,
        };
    }
    finish(state, conversation, segment)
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
        entries: state.entries,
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
