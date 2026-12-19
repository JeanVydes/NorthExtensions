//! Atomic creation of a conversation (also the fork publication path).

use crate::config::StorageConfig;
use crate::filesystem::{
    create_exclusive, ensure_dir, reject_existing, remove_tree, sync_dir, sync_file,
};
use crate::layout::Layout;
use crate::locking::acquire_commit;
use crate::navigation::load_chain;
use crate::transaction::{
    SegmentBuilder, check_transaction, digest_create, encode_checked, validate_unique,
};
use norte_core::Digest;
use north_conversations::{
    Commit, CommitKind, CommitReceipt, ContentRevision, ConversationId, ConversationItem,
    ConversationMetadata, ConversationRecord, CreateConversation, ItemId, OperationId, Revision,
    SCHEMA_VERSION, SegmentId, StoreError, Wait,
};
use std::path::{Path, PathBuf};

/// Receipt reconstructed from a stored commit, for exact retries.
pub(crate) fn receipt_from(
    info: &crate::recovery::scan::CommitInfo,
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
        crate::filesystem::backend(north_conversations::StorageOperation::Rename, error)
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
    );
    if layout.conversation_dir(conversation).exists() {
        let chain = load_chain(layout, config, conversation)?;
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
        request
            .messages
            .iter()
            .map(|message| (message.id, message.message.clone())),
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
    messages: impl Iterator<Item = (ItemId, norte_core::Message)>,
    now: jiff::Timestamp,
) -> Result<CommitReceipt, StoreError> {
    let segment = SegmentId::root(conversation);
    let mut builder = SegmentBuilder::new(
        &staged.file,
        file,
        conversation,
        segment,
        config.max_record_bytes.get(),
    );
    let mut sequence = north_conversations::Sequence::ZERO;
    let mut lines_estimate = 0_usize;
    let metadata_record = ConversationRecord {
        id: ItemId::generate(),
        sequence,
        data: ConversationItem::Metadata(metadata.clone()),
    };
    lines_estimate = lines_estimate
        .checked_add(encode_checked(&metadata_record, config.max_record_bytes.get())?.len())
        .ok_or(StoreError::Overflow)?;
    builder.push(&metadata_record)?;
    sequence = sequence.incremented()?;
    for (id, message) in messages {
        let record = ConversationRecord {
            id,
            sequence,
            data: ConversationItem::Message(message),
        };
        lines_estimate = lines_estimate
            .checked_add(encode_checked(&record, config.max_record_bytes.get())?.len())
            .ok_or(StoreError::Overflow)?;
        if lines_estimate > config.max_transaction_bytes.get() {
            return Err(StoreError::LimitExceeded(
                north_conversations::ResourceLimit::TransactionBytes,
            ));
        }
        builder.push(&record)?;
        sequence = sequence.incremented()?;
    }
    check_transaction(&[], config.max_transaction_bytes.get())?;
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
    let _ = sync_file;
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
