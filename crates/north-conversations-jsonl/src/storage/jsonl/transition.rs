//! Successor preparation shared by transition and revert, and the
//! consumer-driven transition operation.

use crate::config::StorageConfig;
use crate::model::{Commit, CommitKind, ConversationItem, ConversationRecord};
use crate::storage::jsonl::create::receipt_from;
use crate::storage::jsonl::filesystem::{create_exclusive, ensure_dir, remove_tree, sync_dir};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::acquire_commit;
use crate::storage::jsonl::navigation::load_chain;
use crate::storage::jsonl::transaction::transition::{
    PreparedSuccessor, PublishPlan, publish_transition,
};
use crate::storage::jsonl::transaction::{SegmentBuilder, digest_transition, validate_unique};
use norte_core::Digest;
use north_conversations::{
    CommitReceipt, ConversationId, ConversationMetadata, ConversationName, InvalidInput, ItemId,
    NewMessage, OperationId, Revision, SCHEMA_VERSION, SegmentId, StoreError,
    TransitionConversation, Wait,
};
use std::path::PathBuf;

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

/// Begins a successor segment in staging: creates its file and writes
/// the initial metadata record. The caller pushes message records.
pub(crate) fn begin_successor(
    layout: &Layout,
    config: &StorageConfig,
    request: &SuccessorRequest,
) -> Result<(PathBuf, PathBuf, SegmentBuilder), StoreError> {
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
            config.max_transaction_bytes.get(),
            config.max_segment_records.get(),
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
        let metadata_record = ConversationRecord {
            id: ItemId::generate(),
            sequence: builder.next_sequence(),
            data: ConversationItem::Metadata(metadata),
        };
        builder.push(&metadata_record)?;
        Ok((staging_dir.clone(), staging_file.clone(), builder))
    })();
    match result {
        Ok(parts) => Ok(parts),
        Err(error) => {
            let _ = remove_tree(&staging_dir);
            let _ = sync_dir(&layout.staging());
            Err(error)
        }
    }
}

/// Writes the seed commit, synchronizes the staging directory, and
/// returns the prepared successor ready for publication.
pub(crate) fn finish_successor(
    layout: &Layout,
    staging_dir: PathBuf,
    staging_file: PathBuf,
    builder: SegmentBuilder,
    request: &SuccessorRequest,
) -> Result<PreparedSuccessor, StoreError> {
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
    let result = builder.finish(seed, ItemId::generate());
    let (seed_commit, seed_digest) = match result {
        Ok(parts) => parts,
        Err(error) => {
            let _ = remove_tree(&staging_dir);
            let _ = sync_dir(&layout.staging());
            return Err(error);
        }
    };
    if let Err(error) = sync_dir(&staging_dir) {
        let _ = remove_tree(&staging_dir);
        let _ = sync_dir(&layout.staging());
        return Err(error);
    }
    let _ = layout;
    Ok(PreparedSuccessor {
        staging_dir,
        staging_file,
        seed_commit,
        seed_digest,
    })
}

/// Writes metadata and messages of a successor into staging and commits
/// its seed; the file is synchronized but not yet published.
pub(crate) fn prepare_successor(
    layout: &Layout,
    config: &StorageConfig,
    request: &SuccessorRequest,
    messages: Vec<NewMessage>,
) -> Result<PreparedSuccessor, StoreError> {
    let (staging_dir, staging_file, mut builder) = begin_successor(layout, config, request)?;
    let result = (|| {
        for message in messages {
            let record = ConversationRecord {
                id: message.id,
                sequence: builder.next_sequence(),
                data: ConversationItem::message(
                    message.message,
                    message.provenance,
                    message.evidence,
                ),
            };
            builder.push(&record)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = remove_tree(&staging_dir);
        let _ = sync_dir(&layout.staging());
        return Err(error);
    }
    finish_successor(layout, staging_dir, staging_file, builder, request)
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
    )?;
    if let Some((index, info)) = chain.find_operation(request.operation_id) {
        if info.request_digest == request_digest {
            let segment = chain
                .segment_ids()
                .get(index)
                .copied()
                .unwrap_or_else(|| SegmentId::root(conversation));
            let receipt = receipt_from(info, conversation, segment);
            crate::storage::jsonl::transaction::append::resync(
                &layout.segment_file(conversation, segment),
            )
            .and_then(|()| {
                crate::storage::jsonl::transaction::append::resync(
                    &layout.segment_file(conversation, receipt.segment_id),
                )
            })
            .map_err(|_| StoreError::OutcomeUnknown {
                operation: request.operation_id,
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
    let messages: Vec<NewMessage> = request.messages.clone();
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
