//! Atomic creation of a conversation (also the fork publication path).

use crate::config::StorageConfig;
use crate::model::{Commit, CommitKind, ConversationItem, ConversationRecord};
use crate::storage::jsonl::filesystem::{
    create_exclusive, ensure_dir, reject_existing, remove_tree, sync_dir,
};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::acquire_commit;
use crate::storage::jsonl::navigation::load_chain;
use crate::storage::jsonl::transaction::{SegmentBuilder, digest_create, validate_unique};
use norte_core::Digest;
use north_conversations::{
    CommitReceipt, ContentRevision, ConversationId, ConversationMetadata, CreateConversation,
    ItemId, OperationId, Revision, SCHEMA_VERSION, SegmentId, StoreError, Wait,
};
use std::path::{Path, PathBuf};

/// Receipt reconstructed from a stored commit, for exact retries.
pub(crate) fn receipt_from(
    info: &crate::storage::jsonl::recovery::scan::CommitInfo,
    conversation: ConversationId,
    segment: SegmentId,
) -> CommitReceipt {
    let segment_id = match &info.kind {
        CommitKind::Transition { successor, .. } => *successor,
        _ => segment,
    };
    CommitReceipt {
        operation_id: info.operation_id,
        conversation_id: conversation,
        segment_id,
        revision: info.revision,
        content_revision: info.content_revision,
        committed_at: info.committed_at,
    }
}

/// Builds the initial metadata of a root segment.
pub(crate) fn root_metadata(
    conversation: ConversationId,
    name: north_conversations::ConversationName,
    created_at: jiff::Timestamp,
    origin: north_conversations::SegmentOrigin,
) -> ConversationMetadata {
    ConversationMetadata {
        schema_version: SCHEMA_VERSION,
        conversation_id: conversation,
        segment_id: SegmentId::root(conversation),
        name,
        created_at,
        segment_created_at: created_at,
        previous: None,
        next: None,
        origin,
    }
}

/// One prepared staging directory for a new conversation.
pub(crate) struct StagedConversation {
    pub dir: PathBuf,
    pub file: PathBuf,
}

/// Creates an exclusive staging directory and its root segment file.
pub(crate) fn begin_staged(
    layout: &Layout,
    conversation: ConversationId,
) -> Result<(StagedConversation, std::fs::File), StoreError> {
    let dir = layout
        .staging()
        .join(format!("create-{}", ItemId::generate()));
    ensure_dir(&dir)?;
    let file_path = dir.join(format!("{}.jsonl", SegmentId::root(conversation)));
    let file = create_exclusive(&file_path)?;
    Ok((
        StagedConversation {
            dir,
            file: file_path,
        },
        file,
    ))
}

/// Atomically renames a staged conversation directory into `data/`.
pub(crate) fn publish_staged(
    layout: &Layout,
    conversation: ConversationId,
    staged: &StagedConversation,
) -> Result<(), StoreError> {
    let destination = layout.conversation_dir(conversation);
    reject_existing(&destination)?;
    sync_dir(&staged.dir)?;
    std::fs::rename(&staged.dir, &destination).map_err(|error| {
        crate::storage::jsonl::filesystem::backend(
            north_conversations::StorageOperation::Rename,
            error,
        )
    })?;
    sync_dir(&layout.staging())?;
    sync_dir(&layout.data())?;
    Ok(())
}

/// Discards a staged conversation that was never published.
pub(crate) fn discard_staged(layout: &Layout, staged: &StagedConversation) {
    let _ = remove_tree(&staged.dir);
    let _ = sync_dir(&layout.staging());
}

/// Executes the create operation.
pub(crate) fn execute_create(
    layout: &Layout,
    config: &StorageConfig,
    request: &CreateConversation,
    wait: &Wait,
) -> Result<CommitReceipt, StoreError> {
    validate_unique(&request.messages)?;
    let conversation = request.id;
    let _guard = acquire_commit(&layout.commit_lock(conversation), wait)?;
    if layout.retired_marker(conversation).exists() {
        return Err(StoreError::RetiredConversation { conversation });
    }
    let request_digest = digest_create(
        request.operation_id,
        conversation,
        &request.name,
        &request.messages,
    )?;
    if layout.conversation_dir(conversation).exists() {
        let chain = load_chain(layout, config, conversation)?;
        if let Some((index, info)) = chain.find_operation(request.operation_id) {
            if info.request_digest == request_digest {
                let segment = chain
                    .segment_ids()
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| SegmentId::root(conversation));
                let receipt = receipt_from(info, conversation, segment);
                crate::storage::jsonl::transaction::append::resync(
                    &layout.segment_file(conversation, SegmentId::root(conversation)),
                )
                .and_then(|()| sync_dir(&layout.data()))
                .map_err(|_| StoreError::OutcomeUnknown {
                    operation: request.operation_id,
                })?;
                return Ok(receipt);
            }
            return Err(StoreError::OperationConflict {
                operation: request.operation_id,
            });
        }
        return Err(StoreError::AlreadyExists { conversation });
    }
    let now = jiff::Timestamp::now();
    let (staged, file) = begin_staged(layout, conversation)?;
    let result = build_and_publish(
        layout,
        config,
        conversation,
        &staged,
        file,
        request.operation_id,
        request_digest,
        &root_metadata(
            conversation,
            request.name.clone(),
            now,
            north_conversations::SegmentOrigin::Original,
        ),
        request.messages.clone(),
        now,
    );
    match result {
        Ok(receipt) => Ok(receipt),
        Err(error) => {
            discard_staged(layout, &staged);
            Err(error)
        }
    }
}

/// Builds a root segment in staging, commits it, and publishes it.
#[allow(
    clippy::too_many_arguments,
    reason = "publication needs the full commit context in one call"
)]
pub(crate) fn build_and_publish(
    layout: &Layout,
    config: &StorageConfig,
    conversation: ConversationId,
    staged: &StagedConversation,
    file: std::fs::File,
    operation: OperationId,
    request_digest: Digest,
    metadata: &ConversationMetadata,
    messages: Vec<north_conversations::NewMessage>,
    now: jiff::Timestamp,
) -> Result<CommitReceipt, StoreError> {
    let segment = SegmentId::root(conversation);
    let mut builder = SegmentBuilder::new(
        &staged.file,
        file,
        conversation,
        segment,
        config.max_record_bytes.get(),
        config.max_transaction_bytes.get(),
        config.max_segment_records.get(),
    );
    let mut sequence = north_conversations::Sequence::ZERO;
    let metadata_record = ConversationRecord {
        id: ItemId::generate(),
        sequence,
        data: ConversationItem::Metadata(metadata.clone()),
    };
    builder.push(&metadata_record)?;
    sequence = sequence.incremented()?;
    for message in messages {
        let record = ConversationRecord {
            id: message.id,
            sequence,
            data: ConversationItem::message(message.message, message.provenance, message.evidence),
        };
        builder.push(&record)?;
        sequence = sequence.incremented()?;
    }
    finish_and_publish_root(
        layout,
        conversation,
        staged,
        builder,
        operation,
        request_digest,
        now,
    )
}

/// Writes the create commit into a prepared root segment and publishes it.
#[allow(
    clippy::too_many_arguments,
    reason = "publication needs the full commit context in one call"
)]
pub(crate) fn finish_and_publish_root(
    layout: &Layout,
    conversation: ConversationId,
    staged: &StagedConversation,
    builder: SegmentBuilder,
    operation: OperationId,
    request_digest: Digest,
    now: jiff::Timestamp,
) -> Result<CommitReceipt, StoreError> {
    let segment = SegmentId::root(conversation);
    let commit = Commit {
        operation_id: operation,
        previous_revision: Revision::ZERO,
        revision: Revision::new(1),
        content_revision: ContentRevision::new(1),
        committed_at: now,
        record_count: std::num::NonZeroU64::MIN,
        kind: CommitKind::Create,
        request_digest,
        digest: Digest::of(&[]),
    };
    let (filled, _prefix) = builder.finish(commit, ItemId::generate())?;
    publish_staged(layout, conversation, staged)?;
    let _ = Path::new("");
    Ok(CommitReceipt {
        operation_id: operation,
        conversation_id: conversation,
        segment_id: segment,
        revision: filled.revision,
        content_revision: filled.content_revision,
        committed_at: filled.committed_at,
    })
}
