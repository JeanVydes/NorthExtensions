//! Prefix copying shared by fork and revert.
//!
//! The source segment is scanned once incrementally and each copied
//! message is written straight into the staged builder; no whole-segment
//! payload accumulation or clone of unrelated messages occurs.

use crate::config::StorageConfig;
use crate::model::{ConversationItem, ConversationRecord};
use crate::storage::jsonl::transaction::SegmentBuilder;
use north_conversations::{ConversationId, ItemId, MessageBoundary, SegmentId, StoreError};
use std::path::Path;

/// One prefix copy request over a published segment.
pub(crate) struct PrefixCopy<'a> {
    /// Segment file to read.
    pub path: &'a Path,
    /// Owning conversation of the source segment.
    pub conversation: ConversationId,
    /// Source segment identity.
    pub segment: SegmentId,
    /// Message the boundary applies to.
    pub item: ItemId,
    /// Whether the selected message is included.
    pub boundary: MessageBoundary,
    /// Backend limits.
    pub config: &'a StorageConfig,
}

/// Copies the prefix into `builder` with fresh entry identities.
///
/// Returns `Ok(false)` when the selected message is not committed in the
/// segment; the builder then holds only what was copied before the point
/// of discovery, so callers must discard it.
pub(crate) fn copy_prefix(
    builder: &mut SegmentBuilder,
    request: &PrefixCopy<'_>,
) -> Result<bool, StoreError> {
    let mut found = false;
    let mut stopped = false;
    {
        let mut on_entry =
            |entry: crate::storage::jsonl::recovery::scan::ScannedEntry| -> Result<(), StoreError> {
                if stopped {
                    return Ok(());
                }
                let is_selected = entry.item_id == request.item;
                if is_selected {
                    found = true;
                    if request.boundary == MessageBoundary::Before {
                        stopped = true;
                        return Ok(());
                    }
                }
                let record = ConversationRecord {
                    id: ItemId::generate(),
                    sequence: builder.next_sequence(),
                    data: ConversationItem::message(
                        entry.message,
                        entry.provenance,
                        entry.evidence,
                    ),
                };
                builder.push(&record)?;
                if is_selected {
                    stopped = true;
                }
                Ok(())
            };
        crate::storage::jsonl::recovery::scan::scan_segment_each(
            request.path,
            request.conversation,
            request.segment,
            request.config,
            Some(&mut on_entry),
        )?;
    }
    Ok(found)
}
