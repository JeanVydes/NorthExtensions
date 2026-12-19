//! Fork: publishing a copied prefix as an independent conversation.

use crate::config::StorageConfig;
use crate::create::{begin_staged, build_and_publish, discard_staged, receipt_from, root_metadata};
use crate::layout::Layout;
use crate::locking::acquire_commit_pair;
use crate::navigation::load_chain;
use crate::recovery::scan::scan_segment;
use north_conversations::{
    CommitReceipt, ForkConversation, InvalidInput, ItemId, MessageBoundary, SegmentId, StoreError,
    Wait,
};

/// Copies the prefix ending at `item` (per boundary) with fresh identities.
pub(crate) fn copied_prefix(
    entries: &[crate::recovery::scan::ScannedEntry],
    item: ItemId,
    boundary: MessageBoundary,
) -> Option<Vec<(ItemId, norte_core::Message)>> {
    let selected = entries.iter().find(|entry| entry.item_id == item)?;
    let selected_sequence = selected.sequence;
    let mut copied = Vec::new();
    for entry in entries {
        let include = match boundary {
            MessageBoundary::Through => entry.sequence <= selected_sequence,
            MessageBoundary::Before => entry.sequence < selected_sequence,
        };
        if include {
            copied.push((ItemId::generate(), entry.message.clone()));
        }
    }
    Some(copied)
}

/// Executes the fork operation.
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
    let request_digest = crate::transaction::digest_fork(
        request.operation_id,
        &request.source,
        request.boundary,
        destination,
        &request.name,
    );
    if layout.conversation_dir(destination).exists() {
        let chain = load_chain(layout, config, destination)?;
        if let Some((index, info)) = chain.find_operation(request.operation_id) {
            if info.request_digest == request_digest {
                let segment = chain
                    .segment_ids()
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| SegmentId::root(destination));
                return Ok(Some(receipt_from(info, destination, segment)));
            }
            return Err(StoreError::OperationConflict {
                operation: request.operation_id,
            });
        }
        return Err(StoreError::AlreadyExists {
            conversation: destination,
        });
    }
    let source_chain = match load_chain(layout, config, source_conversation) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    if source_chain.index_of(request.source.segment_id).is_none() {
        return Ok(None);
    }
    let source_path = layout.segment_file(source_conversation, request.source.segment_id);
    let scan = scan_segment(
        &source_path,
        source_conversation,
        request.source.segment_id,
        config.max_record_bytes.get(),
        config.max_transaction_bytes.get(),
        crate::recovery::scan::ScanMode::Collect,
    )?;
    let Some(messages) = copied_prefix(&scan.entries, request.source.item_id, request.boundary)
    else {
        return Ok(None);
    };
    let now = jiff::Timestamp::now();
    let (staged, file) = begin_staged(layout, destination)?;
    let result = build_and_publish(
        layout,
        config,
        destination,
        &staged,
        file,
        request.operation_id,
        request_digest,
        &root_metadata(
            destination,
            request.name.clone(),
            now,
            north_conversations::SegmentOrigin::Fork {
                source: request.source,
            },
        ),
        messages.into_iter(),
        now,
    );
    match result {
        Ok(receipt) => Ok(Some(receipt)),
        Err(error) => {
            discard_staged(layout, &staged);
            let _ = InvalidInput::InvalidSource;
            Err(error)
        }
    }
}
