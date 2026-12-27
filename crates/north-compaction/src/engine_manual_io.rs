//! Manual compaction snapshot reader, writer acquisition, and outcome type.

use crate::engine::CompactionEngine;
use crate::error::CompactionError;
use norte_core::Message;
use north_agent_loop::ContextPrepareRequest;
use north_conversations::{
    ConversationId, ConversationSnapshot, ConversationStore, ConversationWriter, ItemId,
    MessageEvidence, MessageProvenance, PageLimit, ReadRequest, SegmentId, Wait,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const MANUAL_PAGE_SIZE: usize = 64;
const MAX_MANUAL_MESSAGES: usize = 4096;

pub(super) enum AcquireOutcome {
    Acquired(ConversationWriter),
    Busy,
    Absent,
}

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

/// Releases a held writer, reporting a secondary failure without hiding the
/// primary operation result.
pub(super) fn release_writer(
    store: &dyn ConversationStore<Writer = ConversationWriter>,
    writer: ConversationWriter,
) {
    if let Err(error) = store.release_writer(writer) {
        eprintln!("north: conversation writer release failed: {error}");
    }
}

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

impl CompactionEngine {
    pub(super) async fn try_acquire_tracked(
        &self,
        conversation: ConversationId,
    ) -> Result<AcquireOutcome, CompactionError> {
        let store = Arc::clone(&self.store);
        let try_wait = Wait::new(std::time::Duration::from_millis(50));
        let task = {
            let _guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                return Err(CompactionError::ShuttingDown);
            }
            self.tasks
                .spawn_blocking(move || store.acquire_writer(conversation, &try_wait))
        };
        match task
            .await
            .map_err(|_| CompactionError::Storage("acquire task failed".into()))?
        {
            Ok(Some(writer)) => Ok(AcquireOutcome::Acquired(writer)),
            Ok(None) => Ok(AcquireOutcome::Absent),
            Err(north_conversations::StoreError::TimedOut) => Ok(AcquireOutcome::Busy),
            Err(_) => Err(CompactionError::Storage("writer acquire failed".into())),
        }
    }

    pub(super) async fn load_manual_request(
        &self,
        conversation: ConversationId,
        binding: north_inference_api::BindingDescriptor,
        cancellation: CancellationToken,
        wait: &Wait,
    ) -> Result<ContextPrepareRequest, CompactionError> {
        let store = Arc::clone(&self.store);
        let wait = wait.clone();
        let task = {
            let _guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                return Err(CompactionError::ShuttingDown);
            }
            self.tasks.spawn_blocking(move || {
                let head = store
                    .head(conversation, &wait)
                    .map_err(|_| CompactionError::Storage("head failed".into()))?
                    .ok_or_else(|| CompactionError::Storage("conversation not found".into()))?;
                let (items, messages, provenances, evidence) =
                    read_all_blocking(&store, &head, &wait)?;
                Ok::<_, CompactionError>((head, items, messages, provenances, evidence))
            })
        };
        let (head, items, messages, provenances, evidence) = task
            .await
            .map_err(|_| CompactionError::Storage("snapshot task failed".into()))??;
        let available_segment_records = self.store.max_segment_records().map(|cap| {
            usize::try_from(cap.saturating_sub(head.record_count)).unwrap_or(usize::MAX)
        });
        let continuity_limits = self.inference.continuity_limits();
        let mut continuity_token_count = 0_usize;
        let mut visited_parts = 0_usize;
        for msg in &messages {
            let _ = msg.try_visit_continuity(64, 65_536, &mut visited_parts, &mut |_| {
                continuity_token_count = continuity_token_count.saturating_add(1);
                Ok(())
            });
        }
        Ok(ContextPrepareRequest {
            conversation,
            segment_id: head.segment_id,
            content_revision: head.version.content_revision,
            binding,
            instructions_bytes: 0,
            tools_bytes: 0,
            messages,
            item_ids: items,
            evidence,
            provenances,
            last_usage: None,
            last_usage_message_count: None,
            output_reserve: None,
            reasoning_reserve: None,
            available_segment_records,
            continuity_token_count,
            max_continuity_tokens: continuity_limits.max_tokens,
            max_continuity_token_bytes: continuity_limits.max_token_bytes,
            cancellation,
            force: true,
        })
    }
}
