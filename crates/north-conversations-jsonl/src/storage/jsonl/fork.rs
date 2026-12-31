//! Fork: publishing a copied prefix as an independent conversation.
//!
//! The source segment is scanned once incrementally; copied messages are
//! written straight into the staged destination as they are committed,
//! without accumulating the source history in memory.

use crate::config::StorageConfig;
use crate::model::{ConversationItem, ConversationRecord};
use crate::storage::jsonl::create::{
    begin_staged, discard_staged, finish_and_publish_root, receipt_from, root_metadata,
};
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::locking::acquire_commit_pair;
use crate::storage::jsonl::navigation::load_chain;
use crate::storage::jsonl::prefix::{PrefixCopy, copy_prefix};
use crate::storage::jsonl::transaction::SegmentBuilder;
use north_conversations::{CommitReceipt, ForkConversation, ItemId, SegmentId, StoreError, Wait};

/// Executes the fork operation.
#[allow(
    clippy::too_many_lines,
    reason = "locks pair, copies prefix and artifacts, and publishes fork atomically"
)]
pub(crate) fn execute_fork(
    layout: &Layout,
    config: &StorageConfig,
    request: &ForkConversation,
    wait: &Wait,
) -> Result<Option<CommitReceipt>, StoreError> {
    let destination = request.destination;
    let source_conversation = request.source.conversation_id;
    let _locks = acquire_commit_pair(
        &layout.commit_lock(destination),
        &layout.commit_lock(source_conversation),
        destination,
        source_conversation,
        wait,
    )?;
    if layout.retired_marker(destination).exists() {
        return Err(StoreError::RetiredConversation {
            conversation: destination,
        });
    }
    let request_digest = crate::storage::jsonl::transaction::digest_fork(
        request.operation_id,
        &request.source,
        request.boundary,
        destination,
        &request.name,
    )?;
    if layout.conversation_dir(destination).exists() {
        return existing_fork(layout, config, request, request_digest).map(Some);
    }
    let source_chain = match load_chain(layout, config, source_conversation) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if source_chain.index_of(request.source.segment_id).is_none() {
        return Ok(None);
    }

    let now = jiff::Timestamp::now();
    let (staged, file) = begin_staged(layout, destination)?;
    let finish = |builder: SegmentBuilder| {
        finish_and_publish_root(
            layout,
            destination,
            &staged,
            builder,
            request.operation_id,
            request_digest,
            now,
        )
    };
    let mut builder = SegmentBuilder::new(
        &staged.file,
        file,
        destination,
        SegmentId::root(destination),
        config.max_record_bytes.get(),
        config.max_transaction_bytes.get(),
        config.max_segment_records.get(),
    );
    let metadata_record = ConversationRecord {
        id: ItemId::generate(),
        sequence: builder.next_sequence(),
        data: ConversationItem::Metadata(root_metadata(
            destination,
            request.name.clone(),
            now,
            north_conversations::SegmentOrigin::Fork {
                source: request.source,
            },
        )),
    };
    if let Err(error) = builder.push(&metadata_record) {
        discard_staged(layout, &staged);
        return Err(error);
    }
    let source_path = layout.segment_file(source_conversation, request.source.segment_id);
    let copy = PrefixCopy {
        path: &source_path,
        conversation: source_conversation,
        segment: request.source.segment_id,
        item: request.source.item_id,
        boundary: request.boundary,
        config,
    };
    match copy_prefix(&mut builder, &copy) {
        Ok(true) => {}
        Ok(false) => {
            discard_staged(layout, &staged);
            return Ok(None);
        }
        Err(error) => {
            discard_staged(layout, &staged);
            return Err(error);
        }
    }
    if let Err(error) = crate::storage::jsonl::artifacts_ops::copy_artifacts_into_staged(
        layout,
        source_conversation,
        destination,
        &staged.dir,
        north_conversations::ArtifactLimits::default(),
    ) {
        discard_staged(layout, &staged);
        return Err(error);
    }
    match finish(builder) {
        Ok(receipt) => Ok(Some(receipt)),
        Err(error) => {
            discard_staged(layout, &staged);
            Err(error)
        }
    }
}

/// Resumes or rejects a fork whose destination already exists.
fn existing_fork(
    layout: &Layout,
    config: &StorageConfig,
    request: &ForkConversation,
    request_digest: norte_core::Digest,
) -> Result<CommitReceipt, StoreError> {
    let destination = request.destination;
    let chain = load_chain(layout, config, destination)?;
    if let Some((index, info)) = chain.find_operation(request.operation_id) {
        if info.request_digest == request_digest {
            let segment = chain
                .segment_ids()
                .get(index)
                .copied()
                .unwrap_or_else(|| SegmentId::root(destination));
            let receipt = receipt_from(info, destination, segment);
            // A recovered receipt must re-establish the full durability of
            // the published creation: segment file, its directory, and the
            // data directory that received the rename.
            crate::storage::jsonl::transaction::append::resync(
                &layout.segment_file(destination, SegmentId::root(destination)),
            )
            .and_then(|()| crate::storage::jsonl::filesystem::sync_dir(&layout.data()))
            .map_err(|_| StoreError::OutcomeUnknown {
                operation: request.operation_id,
            })?;
            return Ok(receipt);
        }
        return Err(StoreError::OperationConflict {
            operation: request.operation_id,
        });
    }
    Err(StoreError::AlreadyExists {
        conversation: destination,
    })
}
