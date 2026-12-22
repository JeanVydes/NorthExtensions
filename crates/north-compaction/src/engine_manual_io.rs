//! Manual compaction snapshot reader and outcome type.

use crate::error::CompactionError;
use norte_core::Message;
use north_conversations::{
    ConversationId, ConversationSnapshot, ConversationStore, ConversationWriter, ItemId,
    MessageEvidence, MessageProvenance, PageLimit, ReadRequest, SegmentId, Wait,
};
use std::sync::Arc;

const MANUAL_PAGE_SIZE: usize = 64;
const MAX_MANUAL_MESSAGES: usize = 4096;

/// Honest outcome of a manual compaction request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManualOutcome {
    /// Transition committed atomically on an idle conversation.
    Applied {
        /// Target conversation.
        conversation: ConversationId,
        /// Predecessor segment.
        from_segment: SegmentId,
        /// Newly committed successor segment.
        to_segment: SegmentId,
        /// Number of leading messages replaced.
        covered_prefix_len: usize,
    },
    /// Conversation writer is busy; validated candidate is queued for atomic
    /// pickup at the next safe turn boundary.
    Prepared {
        /// Target conversation.
        conversation: ConversationId,
        /// Pre-allocated successor segment identity.
        successor: SegmentId,
        /// Number of leading messages covered.
        covered_prefix_len: usize,
    },
}

pub(super) type HistoryColumns = (
    Vec<ItemId>,
    Vec<Message>,
    Vec<MessageProvenance>,
    Vec<MessageEvidence>,
);

pub(super) fn read_all_blocking(
    store: &Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    head: &ConversationSnapshot,
    wait: &Wait,
) -> Result<HistoryColumns, CompactionError> {
    let limit = PageLimit::new(MANUAL_PAGE_SIZE)
        .map_err(|_| CompactionError::Storage("invalid page size".into()))?;
    let (mut after, mut items, mut messages, mut provenances, mut evidence) =
        (None, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    loop {
        let page = store
            .read(
                ReadRequest {
                    snapshot: head.clone(),
                    after,
                    limit,
                },
                wait,
            )
            .map_err(|_| CompactionError::Storage("read failed".into()))?;
        for entry in page.entries {
            if messages.len() >= MAX_MANUAL_MESSAGES {
                return Err(CompactionError::BudgetExceeded(
                    "history exceeds manual compaction limit".into(),
                ));
            }
            items.push(entry.reference.item_id);
            messages.push(entry.message);
            provenances.push(entry.provenance);
            evidence.push(entry.evidence);
        }
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    Ok((items, messages, provenances, evidence))
}
