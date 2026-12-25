//! Per-line decoding, classification, and group buffering for scans.

use crate::model::{ConversationItem, ConversationRecord};
use crate::storage::jsonl::codec::{CodecError, decode_line};
use crate::storage::jsonl::filesystem::LineEnd;
use crate::storage::jsonl::recovery::validate::{Buffered, Partial, check_schema};
use north_conversations::{
    ContentRevision, ConversationId, CorruptionReason, ItemId, Revision, SegmentId, Sequence,
    StoreError,
};
use std::collections::HashSet;

use super::{GroupState, SegmentScan, Tail, checked_push, corrupt, finish};

/// Decodes and validates one line's record identity against scan state.
pub(super) fn read_record(
    line: &[u8],
    state: &Partial,
    group_ids: &HashSet<ItemId>,
    expected: Sequence,
    conversation: ConversationId,
    segment: SegmentId,
) -> Result<ConversationRecord, StoreError> {
    let stripped = line.strip_suffix(b"\n").unwrap_or(line);
    if std::str::from_utf8(stripped).is_err() {
        return Err(corrupt(
            conversation,
            segment,
            Some(expected),
            CorruptionReason::InvalidUtf8,
        ));
    }
    let record = decode_line(stripped).map_err(|error| {
        corrupt(
            conversation,
            segment,
            Some(expected),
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
            Some(expected),
            CorruptionReason::InvalidSequence,
        ));
    }
    if state.ids.contains(&record.id) || group_ids.contains(&record.id) {
        return Err(corrupt(
            conversation,
            segment,
            Some(expected),
            CorruptionReason::DuplicateIdentity,
        ));
    }
    Ok(record)
}

/// Buffers one non-commit record into the current group.
#[allow(
    clippy::too_many_arguments,
    reason = "group state and scan context move together"
)]
pub(super) fn buffer_item(
    record: ConversationRecord,
    line: Vec<u8>,
    state: &Partial,
    group: &mut GroupState,
    max_transaction_bytes: usize,
    conversation: ConversationId,
    segment: SegmentId,
) -> Result<(), StoreError> {
    let sequence = record.sequence;
    if let ConversationItem::Metadata(metadata) = &record.data {
        check_schema(
            metadata,
            state,
            conversation,
            segment,
            sequence,
            &group.records,
        )?;
    }
    group.bytes = checked_push(
        group.bytes,
        line.len(),
        max_transaction_bytes,
        conversation,
        segment,
        sequence,
    )?;
    group.ids.insert(record.id);
    group.records.push(Buffered { record, line });
    Ok(())
}

/// What a line ending means for the scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineEndOutcome {
    /// A complete line follows.
    Continue,
    /// The final line is incomplete; the caller finishes the scan.
    Incomplete,
}

/// Classifies one line ending without mutating scan state.
pub(super) fn line_end(
    end: LineEnd,
    state: &Partial,
    conversation: ConversationId,
    segment: SegmentId,
    sequence: Sequence,
) -> Result<LineEndOutcome, StoreError> {
    match end {
        LineEnd::OversizeLf => Err(corrupt(
            conversation,
            segment,
            Some(sequence),
            CorruptionReason::InvalidRecord,
        )),
        LineEnd::Eof | LineEnd::OversizeEof => {
            if state.last_commit.is_some() {
                Ok(LineEndOutcome::Incomplete)
            } else {
                Err(corrupt(
                    conversation,
                    segment,
                    Some(sequence),
                    CorruptionReason::MissingCommit,
                ))
            }
        }
        LineEnd::Lf => Ok(LineEndOutcome::Continue),
    }
}

/// Finalizes a scan that reached the file end.
pub(super) fn close_scan(
    mut state: Partial,
    group: &GroupState,
    conversation: ConversationId,
    segment: SegmentId,
) -> Result<SegmentScan, StoreError> {
    if !group.records.is_empty() && state.last_commit.is_some() {
        state.tail = Tail::Recoverable {
            truncate_to: state.committed_len,
        };
    }
    finish(state, conversation, segment)
}

/// Scan state before any record has been committed.
pub(super) fn empty_state() -> Partial {
    Partial {
        first: None,
        effective: None,
        ids: HashSet::new(),
        operations: Vec::new(),
        revision: Revision::ZERO,
        content_revision: ContentRevision::ZERO,
        committed_len: 0,
        record_count: 0,
        tail: Tail::Clean,
        first_prefix_digest: None,
        last_commit: None,
    }
}
