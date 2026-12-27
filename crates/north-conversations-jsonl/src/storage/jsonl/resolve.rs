//! Single-pass and per-segment message resolution over validated chains.

use crate::config::StorageConfig;
use crate::storage::jsonl::layout::Layout;
use crate::storage::jsonl::navigation::load_chain;
use north_conversations::{ConversationId, ItemId, MessageEntry, MessageRef, StoreError};

/// Resolves one historical message reference without retaining
/// unrelated message payloads; the segment is still fully validated.
pub(crate) fn execute_resolve(
    layout: &Layout,
    config: &StorageConfig,
    reference: MessageRef,
) -> Result<Option<MessageEntry>, StoreError> {
    let chain = match load_chain(layout, config, reference.conversation_id) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let Some(index) = chain.index_of(reference.segment_id) else {
        return Ok(None);
    };
    if chain
        .scans
        .get(index)
        .is_some_and(|scan| !scan.ids.contains(&reference.item_id))
    {
        return Ok(None);
    }
    scan_entry(layout, config, reference)
}

/// Finds the most recent published entry matching `item_id` anywhere in
/// `conversation`'s validated chain in one pass.
pub(crate) fn execute_find_item(
    layout: &Layout,
    config: &StorageConfig,
    conversation: ConversationId,
    item_id: ItemId,
) -> Result<Option<MessageEntry>, StoreError> {
    let chain = match load_chain(layout, config, conversation) {
        Ok(chain) => chain,
        Err(StoreError::NotFound { .. } | StoreError::RetiredConversation { .. }) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    for scan in chain.scans.iter().rev() {
        if scan.ids.contains(&item_id) {
            return scan_entry(
                layout,
                config,
                MessageRef {
                    conversation_id: conversation,
                    segment_id: scan.first_metadata.segment_id,
                    item_id,
                },
            );
        }
    }
    Ok(None)
}

fn scan_entry(
    layout: &Layout,
    config: &StorageConfig,
    reference: MessageRef,
) -> Result<Option<MessageEntry>, StoreError> {
    let path = layout.segment_file(reference.conversation_id, reference.segment_id);
    let mut found: Option<MessageEntry> = None;
    {
        let mut on_entry =
            |entry: crate::storage::jsonl::recovery::scan::ScannedEntry| -> Result<(), StoreError> {
                if found.is_none() && entry.item_id == reference.item_id {
                    found = Some(MessageEntry {
                        reference,
                        sequence: entry.sequence,
                        message: entry.message,
                        provenance: entry.provenance,
                        evidence: entry.evidence,
                    });
                }
                Ok(())
            };
        crate::storage::jsonl::recovery::scan::scan_segment_each(
            &path,
            reference.conversation_id,
            reference.segment_id,
            config,
            Some(&mut on_entry),
        )?;
    }
    Ok(found)
}
