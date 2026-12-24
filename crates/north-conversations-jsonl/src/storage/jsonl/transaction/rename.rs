//! Rename commits: metadata-only modification under the commit lock.

use super::append::{resync, truncate_tail, write_group};
use super::{check_transaction, digest_rename, encode_checked};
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
    CommitReceipt, ItemId, RenameConversation, ResourceLimit, SegmentId, StoreError, Wait,
};

/// Executes one rename commit; no logical writer is required.
pub(crate) fn execute_rename(
    layout: &Layout,
    config: &StorageConfig,
    conversation: north_conversations::ConversationId,
    request: &RenameConversation,
    wait: &Wait,
) -> Result<CommitReceipt, StoreError> {
    let _guard = acquire_commit(&layout.commit_lock(conversation), wait)?;
    let chain = load_chain(layout, config, conversation)?;
    let request_digest = digest_rename(request.operation_id, conversation, &request.name)?;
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
    let segment_id = active.first_metadata.segment_id;
    let total_after = active
        .record_count
        .checked_add(2)
        .ok_or(StoreError::Overflow)?;
    // Rename also preserves the two records a future transition needs.
    if total_after
        .checked_add(2)
        .is_none_or(|total| total > config.max_segment_records.get())
    {
        return Err(StoreError::LimitExceeded(ResourceLimit::SegmentRecords));
    }
    if let Tail::Recoverable { truncate_to } = active.tail {
        truncate_tail(&layout.segment_file(conversation, segment_id), truncate_to)?;
    }
    let mut metadata = active.effective_metadata.clone();
    metadata.name = request.name.clone();
    let record = ConversationRecord {
        id: ItemId::generate(),
        sequence: north_conversations::Sequence::new(active.record_count),
        data: ConversationItem::Metadata(metadata),
    };
    let line = encode_checked(&record, config.max_record_bytes.get())?;
    let revision = active.revision.incremented()?;
    let commit_id = ItemId::generate();
    let mut commit = Commit {
        operation_id: request.operation_id,
        previous_revision: active.revision,
        revision,
        content_revision: active.content_revision,
        committed_at: jiff::Timestamp::now(),
        record_count: std::num::NonZeroU64::MIN,
        kind: CommitKind::Rename,
        request_digest,
        digest: Digest::of(&[]),
    };
    let commit_sequence = north_conversations::Sequence::new(total_after.saturating_sub(1));
    commit.digest = commit_digest(
        conversation,
        segment_id,
        commit_id,
        commit_sequence,
        &commit,
        std::slice::from_ref(&line),
    )?;
    let commit_record = ConversationRecord {
        id: commit_id,
        sequence: commit_sequence,
        data: ConversationItem::Commit(commit.clone()),
    };
    let commit_line = encode_checked(&commit_record, config.max_record_bytes.get())?;
    let lines = vec![line, commit_line];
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
        content_revision: active.content_revision,
        committed_at: commit.committed_at,
    })
}
