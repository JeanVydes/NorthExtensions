//! Revert: republishing a copied prefix as a successor segment.

use crate::config::StorageConfig;
use crate::create::receipt_from;
use crate::fork::copied_prefix;
use crate::layout::Layout;
use crate::locking::acquire_commit;
use crate::navigation::load_chain;
use crate::recovery::scan::scan_segment;
use crate::transaction::transition::{PublishPlan, publish_transition};
use crate::transition::{SuccessorRequest, prepare_successor, validate_successor};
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
    let request_digest = crate::transaction::digest_revert(
        request.operation_id,
        request.expected,
        &request.source,
        request.boundary,
        request.successor,
    );
    if let Some((index, info)) = chain.find_operation(request.operation_id) {
        if info.request_digest == request_digest {
            let segment = chain
                .segment_ids()
                .get(index)
                .copied()
                .unwrap_or_else(|| SegmentId::root(conversation));
            return Ok(Some(receipt_from(info, conversation, segment)));
        }
        return Err(StoreError::OperationConflict {
            operation: request.operation_id,
        });
    }
    let active = chain
        .active()
        .ok_or_else(|| StoreError::InvalidInput(InvalidInput::InvalidRevision))?;
    if active.content_revision != request.expected {
        return Err(StoreError::RevisionConflict {
            expected: request.expected,
            actual: active.content_revision,
        });
    }
    if chain.index_of(request.source.segment_id).is_none() {
        return Ok(None);
    }
    validate_successor(
        conversation,
        active.first_metadata.segment_id,
        &chain.segment_ids(),
        request.successor,
    )?;
    let source_path = layout.segment_file(conversation, request.source.segment_id);
    let scan = scan_segment(
        &source_path,
        conversation,
        request.source.segment_id,
        config.max_record_bytes.get(),
        config.max_transaction_bytes.get(),
        crate::recovery::scan::ScanMode::Collect,
    )?;
    let Some(messages) = copied_prefix(&scan.entries, request.source.item_id, request.boundary)
    else {
        return Ok(None);
    };
    let predecessor = active.first_metadata.segment_id;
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
    let prepared = prepare_successor(layout, config, &successor_request, messages)?;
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
