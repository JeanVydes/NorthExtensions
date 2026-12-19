//! Successor preparation shared by transition and revert, and the
//! consumer-driven transition operation.

use crate::config::StorageConfig;
use crate::create::receipt_from;
use crate::filesystem::{create_exclusive, ensure_dir, remove_tree, sync_dir};
use crate::layout::Layout;
use crate::locking::acquire_commit;
use crate::navigation::load_chain;
use crate::transaction::transition::{PreparedSuccessor, PublishPlan, publish_transition};
use crate::transaction::{SegmentBuilder, digest_transition, encode_checked, validate_unique};
use norte_core::Digest;
use north_conversations::{
    Commit, CommitKind, CommitReceipt, ConversationId, ConversationItem, ConversationMetadata,
    ConversationName, ConversationRecord, InvalidInput, ItemId, NewMessage, OperationId,
    ResourceLimit, Revision, SCHEMA_VERSION, SegmentId, StoreError, TransitionConversation, Wait,
};

/// Inputs for preparing a successor segment in staging.
pub(crate) struct SuccessorRequest {
    pub conversation: ConversationId,
    pub predecessor: SegmentId,
    pub successor: SegmentId,
    pub origin: north_conversations::SegmentOrigin,
    pub name: ConversationName,
    pub created_at: jiff::Timestamp,
    pub operation_id: OperationId,
    pub request_digest: Digest,
    pub previous_revision: Revision,
    pub revision: Revision,
    pub content_revision: north_conversations::ContentRevision,
    pub committed_at: jiff::Timestamp,
}

/// Writes metadata and messages of a successor into staging and commits
/// its seed; the file is synchronized but not yet published.
pub(crate) fn prepare_successor(
    layout: &Layout,
    config: &StorageConfig,
    request: &SuccessorRequest,
    messages: Vec<(ItemId, norte_core::Message)>,
) -> Result<PreparedSuccessor, StoreError> {
    let staging_dir = layout
        .staging()
        .join(format!("successor-{}", ItemId::generate()));
    ensure_dir(&staging_dir)?;
    let staging_file = staging_dir.join(format!("{}.jsonl", request.successor));
    let result = (|| {
        let file = create_exclusive(&staging_file)?;
        let mut builder = SegmentBuilder::new(
            &staging_file,
            file,
            request.conversation,
            request.successor,
            config.max_record_bytes.get(),
        );
        let metadata = ConversationMetadata {
            schema_version: SCHEMA_VERSION,
            conversation_id: request.conversation,
            segment_id: request.successor,
            name: request.name.clone(),
            created_at: request.created_at,
            segment_created_at: request.committed_at,
            previous: Some(request.predecessor),
            next: None,
            origin: request.origin.clone(),
        };
        let mut sequence = north_conversations::Sequence::ZERO;
        let mut estimated = 0_usize;
        let metadata_record = ConversationRecord {
            id: ItemId::generate(),
            sequence,
            data: ConversationItem::Metadata(metadata),
        };
        estimated = add_estimate(estimated, &metadata_record, config)?;
        builder.push(&metadata_record)?;
        sequence = sequence.incremented()?;
        for (id, message) in messages {
            let record = ConversationRecord {
                id,
                sequence,
                data: ConversationItem::Message(message),
            };
            estimated = add_estimate(estimated, &record, config)?;
            if estimated > config.max_transaction_bytes.get() {
                return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
            }
            builder.push(&record)?;
            sequence = sequence.incremented()?;
        }
        let seed = Commit {
            operation_id: request.operation_id,
            previous_revision: request.previous_revision,
            revision: request.revision,
            content_revision: request.content_revision,
            committed_at: request.committed_at,
            record_count: std::num::NonZeroU64::MIN,
            kind: CommitKind::Seed {
                predecessor: request.predecessor,
            },
            request_digest: request.request_digest,
            digest: Digest::of(&[]),
        };
        let (seed_commit, seed_digest) = builder.finish(seed, ItemId::generate())?;
        sync_dir(&staging_dir)?;
        Ok(PreparedSuccessor {
            staging_dir: staging_dir.clone(),
            staging_file,
            seed_commit,
            seed_digest,
        })
    })();
    match result {
        Ok(prepared) => Ok(prepared),
        Err(error) => {
            let _ = remove_tree(&staging_dir);
            let _ = sync_dir(&layout.staging());
            Err(error)
        }
    }
}

fn add_estimate(
    current: usize,
    record: &ConversationRecord,
    config: &StorageConfig,
) -> Result<usize, StoreError> {
    current
        .checked_add(encode_checked(record, config.max_record_bytes.get())?.len())
        .ok_or(StoreError::Overflow)
}

/// Validates a successor identity against the published chain.
pub(crate) fn validate_successor(
    conversation: ConversationId,
    active_segment: SegmentId,
    chain_segments: &[SegmentId],
    successor: SegmentId,
) -> Result<(), StoreError> {
    if successor == active_segment
        || successor == SegmentId::root(conversation)
        || chain_segments.contains(&successor)
    {
        return Err(StoreError::InvalidInput(InvalidInput::InvalidSuccessor));
    }
    Ok(())
}

/// Executes the consumer-driven transition operation.
pub(crate) fn execute_transition(
    layout: &Layout,
    config: &StorageConfig,
    conversation: ConversationId,
    request: &TransitionConversation,
    wait: &Wait,
) -> Result<CommitReceipt, StoreError> {
    validate_unique(&request.messages)?;
    let _guard = acquire_commit(&layout.commit_lock(conversation), wait)?;
    let chain = load_chain(layout, config, conversation)?;
    let request_digest = digest_transition(
        request.operation_id,
        conversation,
        request.expected,
        request.successor,
        &request.messages,
    );
    if let Some((index, info)) = chain.find_operation(request.operation_id) {
        if info.request_digest == request_digest {
            let segment = chain
                .segment_ids()
                .get(index)
                .copied()
                .unwrap_or_else(|| SegmentId::root(conversation));
            return Ok(receipt_from(info, conversation, segment));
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
        origin: north_conversations::SegmentOrigin::Compaction {
            source: predecessor,
            content_revision,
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
    let messages: Vec<(ItemId, norte_core::Message)> = request
        .messages
        .iter()
        .map(|message: &NewMessage| (message.id, message.message.clone()))
        .collect();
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
    publish_transition(layout, config, &plan, &prepared)
}
