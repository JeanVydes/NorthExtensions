//! Revert: republishing a copied prefix as a successor segment.
//!
//! The source segment is scanned once incrementally and copied messages
//! are written straight into the staged successor as they are committed.

use crate::config::StorageConfig;
use crate::storage::jsonl::create::receipt_from;
use crate::storage::jsonl::filesystem::{remove_tree, sync_dir};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::acquire_commit;
use crate::storage::jsonl::navigation::{load_chain, require_active};
use crate::storage::jsonl::prefix::{PrefixCopy, copy_prefix};
use crate::storage::jsonl::transaction::transition::{PublishPlan, publish_transition};
use crate::storage::jsonl::transition::{
    SuccessorRequest, begin_successor, finish_successor, validate_successor,
};
use north_conversations::{
    CommitReceipt, InvalidInput, RevertConversation, SegmentId, StoreError, Wait,
};

/// Executes the revert operation for a validated writer's conversation.
pub(crate) fn execute_revert(
    layout: &Layout,
    config: &StorageConfig,
    conversation: north_conversations::ConversationId,
    request: &RevertConversation,
    wait: &Wait,
) -> Result<Option<CommitReceipt>, StoreError> {
    if request.source.conversation_id != conversation {
        return Err(StoreError::InvalidInput(InvalidInput::InvalidSource));
    }
    let _guard = acquire_commit(&layout.commit_lock(conversation), wait)?;
    let chain = load_chain(layout, config, conversation)?;
    let request_digest = crate::storage::jsonl::transaction::digest_revert(
        request.operation_id,
        request.expected,
        &request.source,
        request.boundary,
        request.successor,
    )?;
    if chain.find_operation(request.operation_id).is_some() {
        return resumed_revert(layout, &chain, conversation, request, request_digest).map(Some);
    }
    let active = require_active(&chain, conversation)?;
    if active.content_revision != request.expected {
        return Err(StoreError::RevisionConflict {
            expected: request.expected,
            actual: active.content_revision,
        });
    }
    if chain.index_of(request.source.segment_id).is_none() {
        return Ok(None);
    }
    let predecessor = active.first_metadata.segment_id;
    validate_successor(
        conversation,
        predecessor,
        &chain.segment_ids(),
        request.successor,
    )?;
    let revision = active.revision.incremented()?;
    let content_revision = active.content_revision.incremented()?;
    let now = jiff::Timestamp::now();
    let successor_request = SuccessorRequest {
        conversation,
        predecessor,
        successor: request.successor,
        origin: north_conversations::SegmentOrigin::Revert {
            source: request.source,
        },
        name: active.effective_metadata.name.clone(),
        created_at: active.effective_metadata.created_at,
        operation_id: request.operation_id,
        request_digest,
        previous_revision: active.revision,
        revision,
        content_revision,
        committed_at: now,
    };
    let (staging_dir, staging_file, mut builder) =
        begin_successor(layout, config, &successor_request)?;
    let source_path = layout.segment_file(conversation, request.source.segment_id);
    let copy = PrefixCopy {
        path: &source_path,
        conversation,
        segment: request.source.segment_id,
        item: request.source.item_id,
        boundary: request.boundary,
        config,
    };
    match copy_prefix(&mut builder, &copy) {
        Ok(true) => {}
        Ok(false) => {
            let _ = remove_tree(&staging_dir);
            let _ = sync_dir(&layout.staging());
            return Ok(None);
        }
        Err(error) => {
            let _ = remove_tree(&staging_dir);
            let _ = sync_dir(&layout.staging());
            return Err(error);
        }
    }
    let prepared = finish_successor(
        layout,
        staging_dir,
        staging_file,
        builder,
        &successor_request,
    )?;
    let plan = PublishPlan {
        conversation,
        predecessor,
        successor: request.successor,
        operation_id: request.operation_id,
        request_digest,
        previous_revision: active.revision,
        revision,
        content_revision,
        predecessor_metadata: active.effective_metadata.clone(),
        predecessor_record_count: active.record_count,
        predecessor_tail: active.tail,
    };
    Ok(Some(publish_transition(layout, config, &plan, &prepared)?))
}

/// Resumes or rejects a revert whose operation already committed.
fn resumed_revert(
    layout: &Layout,
    chain: &crate::storage::jsonl::navigation::Chain,
    conversation: north_conversations::ConversationId,
    request: &RevertConversation,
    request_digest: norte_core::Digest,
) -> Result<CommitReceipt, StoreError> {
    let Some((index, info)) = chain.find_operation(request.operation_id) else {
        return Err(StoreError::OperationConflict {
            operation: request.operation_id,
        });
    };
    if info.request_digest != request_digest {
        return Err(StoreError::OperationConflict {
            operation: request.operation_id,
        });
    }
    let segment = chain
        .segment_ids()
        .get(index)
        .copied()
        .unwrap_or_else(|| SegmentId::root(conversation));
    let receipt = receipt_from(info, conversation, segment);
    crate::storage::jsonl::transaction::append::resync(
        &layout.segment_file(conversation, receipt.segment_id),
    )
    .and_then(|()| {
        crate::storage::jsonl::transaction::append::resync(
            &layout.segment_file(conversation, segment),
        )
    })
    .map_err(|_| StoreError::OutcomeUnknown {
        operation: request.operation_id,
    })?;
    Ok(receipt)
}
