//! Atomic publication of a successor segment and its transition commit.
//!
//! The successor file (metadata, messages, seed commit) is synchronized in
//! staging, renamed into the conversation directory, and only then does
//! the predecessor commit its `next` link. Before that commit the prepared
//! successor is physically present but unreachable from the root.

use super::append::{truncate_tail, write_group};
use super::{check_transaction, encode_checked};
use crate::config::StorageConfig;
use crate::model::{Commit, CommitKind, ConversationRecord};
use crate::storage::jsonl::codec::commit_digest;
use crate::storage::jsonl::filesystem::{remove_tree, rename_no_overwrite, sync_dir};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::recovery::scan::{Tail, scan_segment};
use norte_core::Digest;
use north_conversations::{
    CommitReceipt, ContentRevision, ConversationId, ConversationMetadata, InvalidInput, ItemId,
    OperationId, ResourceLimit, Revision, SegmentId, StoreError,
};
use std::path::PathBuf;

/// Everything needed to publish one successor and its transition.
pub(crate) struct PublishPlan {
    pub conversation: ConversationId,
    pub predecessor: SegmentId,
    pub successor: SegmentId,
    pub operation_id: OperationId,
    pub request_digest: Digest,
    pub previous_revision: Revision,
    pub revision: Revision,
    pub content_revision: ContentRevision,
    pub predecessor_metadata: ConversationMetadata,
    pub predecessor_record_count: u64,
    pub predecessor_tail: Tail,
}

/// A successor segment fully written and synchronized in staging.
pub(crate) struct PreparedSuccessor {
    pub staging_dir: PathBuf,
    pub staging_file: PathBuf,
    pub seed_commit: Commit,
    pub seed_digest: Digest,
}

/// Publishes the prepared successor and commits the transition.
pub(crate) fn publish_transition(
    layout: &Layout,
    config: &StorageConfig,
    plan: &PublishPlan,
    prepared: &PreparedSuccessor,
) -> Result<CommitReceipt, StoreError> {
    let max_records = config.max_segment_records.get();
    if plan
        .predecessor_record_count
        .checked_add(2)
        .is_none_or(|total| total > max_records)
    {
        return Err(StoreError::LimitExceeded(ResourceLimit::SegmentRecords));
    }
    let conversation_dir = layout.conversation_dir(plan.conversation);
    let destination = layout.segment_file(plan.conversation, plan.successor);
    let (seed_digest, committed_at) = publish_successor(
        layout,
        config,
        plan,
        prepared,
        &destination,
        &conversation_dir,
    )?;

    let predecessor_path = layout.segment_file(plan.conversation, plan.predecessor);
    if let Tail::Recoverable { truncate_to } = plan.predecessor_tail {
        truncate_tail(&predecessor_path, truncate_to)?;
    }
    let mut metadata = plan.predecessor_metadata.clone();
    metadata.next = Some(plan.successor);
    let metadata_id = ItemId::generate();
    let metadata_sequence = plan.predecessor_record_count;
    let metadata_record = ConversationRecord {
        id: metadata_id,
        sequence: north_conversations::Sequence::new(metadata_sequence),
        data: crate::model::ConversationItem::Metadata(metadata),
    };
    let metadata_line = encode_checked(&metadata_record, config.max_record_bytes.get())?;
    let commit_id = ItemId::generate();
    let commit_sequence = north_conversations::Sequence::new(metadata_sequence.saturating_add(1));
    let mut commit = Commit {
        operation_id: plan.operation_id,
        previous_revision: plan.previous_revision,
        revision: plan.revision,
        content_revision: plan.content_revision,
        committed_at,
        record_count: std::num::NonZeroU64::MIN,
        kind: CommitKind::Transition {
            successor: plan.successor,
            seed_digest,
        },
        request_digest: plan.request_digest,
        digest: Digest::of(&[]),
    };
    commit.digest = commit_digest(
        plan.conversation,
        plan.predecessor,
        commit_id,
        commit_sequence,
        &commit,
        std::slice::from_ref(&metadata_line),
    )?;
    let commit_record = ConversationRecord {
        id: commit_id,
        sequence: commit_sequence,
        data: crate::model::ConversationItem::Commit(commit.clone()),
    };
    let commit_line = encode_checked(&commit_record, config.max_record_bytes.get())?;
    let lines = vec![metadata_line, commit_line];
    check_transaction(&lines, config.max_transaction_bytes.get())?;
    write_group(&predecessor_path, &lines, plan.operation_id)?;
    Ok(CommitReceipt {
        operation_id: plan.operation_id,
        conversation_id: plan.conversation,
        segment_id: plan.successor,
        revision: plan.revision,
        content_revision: plan.content_revision,
        committed_at,
    })
}

/// Makes the successor durable and returns its prefix digest and commit
/// time. Reconciliation of an interrupted earlier attempt repairs and
/// re-synchronizes an existing successor before the predecessor's link.
fn publish_successor(
    layout: &Layout,
    config: &StorageConfig,
    plan: &PublishPlan,
    prepared: &PreparedSuccessor,
    destination: &std::path::Path,
    conversation_dir: &std::path::Path,
) -> Result<(Digest, jiff::Timestamp), StoreError> {
    if destination.exists() {
        let _ = remove_tree(&prepared.staging_dir);
        let _ = sync_dir(&layout.staging());
        let scan = scan_segment(destination, plan.conversation, plan.successor, config)?;
        let seed = scan
            .operations
            .first()
            .ok_or(StoreError::InvalidInput(InvalidInput::InvalidSuccessor))?;
        let seed_ok = seed.operation_id == plan.operation_id
            && seed.request_digest == plan.request_digest
            && seed.previous_revision == plan.previous_revision
            && seed.revision == plan.revision
            && seed.content_revision == plan.content_revision
            && matches!(&seed.kind, CommitKind::Seed { predecessor } if *predecessor == plan.predecessor);
        if !seed_ok {
            return Err(StoreError::InvalidInput(InvalidInput::InvalidSuccessor));
        }
        let prefix = scan
            .first_prefix_digest
            .ok_or(StoreError::InvalidInput(InvalidInput::InvalidSuccessor))?;
        // The successor already exists from an interrupted attempt: prove
        // it and its directory are durable before the predecessor commits
        // the link that makes it reachable.
        crate::storage::jsonl::transaction::append::resync(destination)
            .and_then(|()| sync_dir(conversation_dir))
            .map_err(|_| StoreError::OutcomeUnknown {
                operation: plan.operation_id,
            })?;
        return Ok((prefix, seed.committed_at));
    }
    rename_no_overwrite(&prepared.staging_file, destination)?;
    // After the rename the successor may be published even if a later
    // step fails; report the unknown outcome instead of claiming rollback.
    sync_dir(conversation_dir).map_err(|_| StoreError::OutcomeUnknown {
        operation: plan.operation_id,
    })?;
    let _ = remove_tree(&prepared.staging_dir);
    sync_dir(&layout.staging()).map_err(|_| StoreError::OutcomeUnknown {
        operation: plan.operation_id,
    })?;
    Ok((prepared.seed_digest, prepared.seed_commit.committed_at))
}
