//! Durable publication of one prepared transaction group at a file tail.

use crate::storage::jsonl::filesystem::{backend, open_append};
use north_conversations::{OperationId, StoreError};
use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Truncates a recoverable uncommitted tail and synchronizes the file.
pub(crate) fn truncate_tail(path: &Path, truncate_to: u64) -> Result<(), StoreError> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|error| backend(north_conversations::StorageOperation::Write, error))?;
    file.set_len(truncate_to)
        .map_err(|error| backend(north_conversations::StorageOperation::Write, error))?;
    file.sync_all()
        .map_err(|error| backend(north_conversations::StorageOperation::Synchronize, error))?;
    Ok(())
}

/// Re-establishes durable synchronization for a committed segment file
/// and its directory, used before returning a recovered receipt.
pub(crate) fn resync(path: &Path) -> Result<(), StoreError> {
    let file = crate::storage::jsonl::filesystem::open_read(path)?;
    crate::storage::jsonl::filesystem::sync_file(&file)?;
    let parent = path.parent().ok_or_else(|| {
        backend(
            north_conversations::StorageOperation::Open,
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "segment without parent"),
        )
    })?;
    crate::storage::jsonl::filesystem::sync_dir(parent)
}

/// Appends prepared lines and synchronizes; failures after the write has
/// begun are `OutcomeUnknown`, never a claim of rollback.
pub(crate) fn write_group(
    path: &Path,
    lines: &[Vec<u8>],
    operation: OperationId,
) -> Result<(), StoreError> {
    let mut file: File = open_append(path)?;
    write_group_to(&mut file, lines, operation)
}

/// Appends prepared lines to an already-open file and synchronizes.
pub(crate) fn write_group_to(
    file: &mut File,
    lines: &[Vec<u8>],
    operation: OperationId,
) -> Result<(), StoreError> {
    for line in lines {
        if let Err(error) = file.write_all(line) {
            let _ = error;
            return Err(StoreError::OutcomeUnknown { operation });
        }
    }
    if file.sync_all().is_err() {
        return Err(StoreError::OutcomeUnknown { operation });
    }
    Ok(())
}

use super::{check_transaction, digest_append, encode_checked, validate_unique};
use crate::config::StorageConfig;
use crate::model::{Commit, CommitKind, ConversationItem, ConversationRecord};
use crate::storage::jsonl::codec::commit_digest;
use crate::storage::jsonl::create::receipt_from;
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::acquire_commit;
use crate::storage::jsonl::navigation::load_chain;
use crate::storage::jsonl::recovery::scan::Tail;
use norte_core::Digest;
use north_conversations::{
    AppendMessages, CommitReceipt, InvalidInput, ItemId, ResourceLimit, SegmentId, Wait,
};

/// Executes one append commit for a validated writer's conversation.
#[allow(
    clippy::too_many_lines,
    reason = "one commit path from validation through durable append"
)]
pub(crate) fn execute_append(
    layout: &Layout,
    config: &StorageConfig,
    conversation: north_conversations::ConversationId,
    request: &AppendMessages,
    wait: &Wait,
) -> Result<CommitReceipt, StoreError> {
    if request.messages.is_empty() {
        return Err(StoreError::InvalidInput(InvalidInput::EmptyAppend));
    }
    validate_unique(&request.messages)?;
    let _guard = acquire_commit(&layout.commit_lock(conversation), wait)?;
    let chain = load_chain(layout, config, conversation)?;
    let request_digest = digest_append(
        request.operation_id,
        conversation,
        request.expected,
        &request.messages,
    )?;
    if let Some((index, info)) = chain.find_operation(request.operation_id) {
        if info.request_digest == request_digest {
            let segment = chain
                .segment_ids()
                .get(index)
                .copied()
                .unwrap_or_else(|| SegmentId::root(conversation));
            let receipt = receipt_from(info, conversation, segment);
            resync(&layout.segment_file(conversation, receipt.segment_id)).map_err(|_| {
                StoreError::OutcomeUnknown {
                    operation: request.operation_id,
                }
            })?;
            return Ok(receipt);
        }
        return Err(StoreError::OperationConflict {
            operation: request.operation_id,
        });
    }
    let active = crate::storage::jsonl::navigation::require_active(&chain, conversation)?;
    if active.content_revision != request.expected {
        return Err(StoreError::RevisionConflict {
            expected: request.expected,
            actual: active.content_revision,
        });
    }
    for message in &request.messages {
        if active.ids.contains(&message.id) {
            return Err(StoreError::DuplicateItem { item: message.id });
        }
    }
    let segment_id = active.first_metadata.segment_id;
    let total_after = active
        .record_count
        .checked_add(u64::try_from(request.messages.len()).unwrap_or(u64::MAX))
        .and_then(|count| count.checked_add(1))
        .ok_or(StoreError::Overflow)?;
    let max_records = config.max_segment_records.get();
    if total_after
        .checked_add(2)
        .is_none_or(|total| total > max_records)
    {
        return Err(StoreError::LimitExceeded(ResourceLimit::SegmentRecords));
    }
    if let Tail::Recoverable { truncate_to } = active.tail {
        truncate_tail(&layout.segment_file(conversation, segment_id), truncate_to)?;
    }
    let mut lines: Vec<Vec<u8>> = Vec::with_capacity(request.messages.len().saturating_add(1));
    let mut retained = 0_usize;
    let mut next_sequence = north_conversations::Sequence::new(active.record_count);
    for message in &request.messages {
        let sequence = next_sequence;
        next_sequence = next_sequence.incremented()?;
        let record = ConversationRecord {
            id: message.id,
            sequence,
            data: ConversationItem::message(
                message.message.clone(),
                message.provenance.clone(),
                message.evidence.clone(),
            ),
        };
        let encoded = encode_checked(&record, config.max_record_bytes.get())?;
        // Incremental bound before retaining this record in memory. The
        // complete check below also covers the commit record.
        retained = retained
            .checked_add(encoded.len())
            .ok_or(StoreError::Overflow)?;
        if retained > config.max_transaction_bytes.get() {
            return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
        }
        lines.push(encoded);
    }
    let revision = active.revision.incremented()?;
    let content_revision = active.content_revision.incremented()?;
    let commit_id = ItemId::generate();
    let commit_sequence = north_conversations::Sequence::new(total_after.saturating_sub(1));
    let mut commit = Commit {
        operation_id: request.operation_id,
        previous_revision: active.revision,
        revision,
        content_revision,
        committed_at: jiff::Timestamp::now(),
        record_count: std::num::NonZeroU64::new(u64::try_from(request.messages.len()).unwrap_or(0))
            .ok_or(StoreError::InvalidInput(InvalidInput::EmptyAppend))?,
        kind: CommitKind::Append,
        request_digest,
        digest: Digest::of(&[]),
    };
    commit.digest = commit_digest(
        conversation,
        segment_id,
        commit_id,
        commit_sequence,
        &commit,
        &lines,
    )?;
    let commit_record = ConversationRecord {
        id: commit_id,
        sequence: commit_sequence,
        data: ConversationItem::Commit(commit.clone()),
    };
    lines.push(encode_checked(
        &commit_record,
        config.max_record_bytes.get(),
    )?);
    check_transaction(&lines, config.max_transaction_bytes.get())?;
    write_group(
        &layout.segment_file(conversation, segment_id),
        &lines,
        request.operation_id,
    )?;
    Ok(CommitReceipt {
        operation_id: request.operation_id,
        conversation_id: conversation,
        segment_id,
        revision,
        content_revision,
        committed_at: commit.committed_at,
    })
}
