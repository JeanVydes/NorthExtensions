//! Manual compaction entrypoint reusing the exact same preparation and
//! validation pipeline as automatic boundary and background strategies.
//!
//! When the target conversation is idle, acquires `ConversationWriter` only for
//! the atomic commit (never during inference), re-validates `PrefixDigest`, and
//! calls `store.transition`. When the conversation is busy (active loop run),
//! stores the validated candidate for seamless pickup at the next safe turn
//! boundary.

use crate::candidate::strip_message_continuity;
use crate::engine::CompactionEngine;
use crate::error::CompactionError;
use crate::infer::resolve_binding;
use crate::observe::CompactionEvent;
use north_agent_loop::{ContextPrepareRequest, ContextStrategyKind};
use north_conversations::{
    ConversationId, MessageEvidence, NewMessage, PageLimit, ReadRequest, SegmentId,
    TransitionConversation, Wait,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Maximum page size when reading active conversation history for manual
/// compaction.
const MANUAL_PAGE_SIZE: usize = 64;
/// Maximum messages loaded during one manual compaction snapshot.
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
    /// Conversation writer is currently busy; validated candidate is queued for
    /// atomic application at the next safe turn boundary.
    Prepared {
        /// Target conversation.
        conversation: ConversationId,
        /// Pre-allocated successor segment identity.
        successor: SegmentId,
        /// Number of leading messages covered.
        covered_prefix_len: usize,
    },
}

impl CompactionEngine {
    /// Explicitly prepares and applies (or queues if busy) a manual compaction
    /// using the shared pipeline.
    ///
    /// # Errors
    /// Returns a typed [`CompactionError`] on invalid state, authority denial,
    /// inference failure, insufficient reduction, stale prefix, or storage error.
    #[allow(
        clippy::too_many_lines,
        reason = "manual compaction acquires writer only around atomic re-validation and transition"
    )]
    pub async fn compact_manual(
        self: &Arc<Self>,
        conversation: ConversationId,
        cancellation: CancellationToken,
    ) -> Result<ManualOutcome, CompactionError> {
        if self.shutdown.is_cancelled() {
            return Err(CompactionError::ShuttingDown);
        }
        let binding = resolve_binding(&self.models, &self.config, None)?;
        let wait = Wait::with_cancellation(self.config.preparation_timeout, cancellation.clone());
        let snapshot_req = self
            .load_manual_request(conversation, binding, cancellation.clone(), &wait)
            .await?;
        let candidate = self
            .prepare_candidate(&snapshot_req, ContextStrategyKind::Manual, &cancellation)
            .await?;
        let from_segment = candidate.segment_id;
        let successor = candidate.successor;
        let covered_prefix_len = candidate.covered_prefix_len;

        // Try immediate commit under an exclusive writer (non-blocking wait so
        // an active Agent Loop run never deadlocks).
        let store = Arc::clone(&self.store);
        let try_wait = Wait::new(std::time::Duration::from_millis(50));
        let acquired =
            tokio::task::spawn_blocking(move || store.acquire_writer(conversation, &try_wait))
                .await
                .map_err(|_| CompactionError::Storage("acquire task failed".into()))?;
        let maybe_writer = match acquired {
            Ok(Some(writer)) => Some(writer),
            Ok(None) => return Err(CompactionError::Storage("conversation not found".into())),
            Err(north_conversations::StoreError::TimedOut) => None,
            Err(err) => return Err(CompactionError::Storage(err.to_string())),
        };
        let Some(mut writer) = maybe_writer else {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.store_ready_locked(&mut guard, candidate);
            return Ok(ManualOutcome::Prepared {
                conversation,
                successor,
                covered_prefix_len,
            });
        };

        // Re-read active history under the held writer and atomically verify
        // prefix validity before publishing the successor segment.
        let store = Arc::clone(&self.store);
        let cfg_digest = self.config.policy_digest;
        let commit_wait = Wait::with_cancellation(self.config.preparation_timeout, cancellation);
        let commit_res = tokio::task::spawn_blocking(move || {
            let head = store
                .head(conversation, &commit_wait)
                .map_err(|err| CompactionError::Storage(err.to_string()))?
                .ok_or_else(|| CompactionError::Storage("missing head".into()))?;
            let (items, messages, provenances, evidence) =
                read_all_blocking(&store, &head, &commit_wait)?;
            candidate.validate_against(
                conversation,
                head.segment_id,
                &items,
                &messages,
                &provenances,
                &evidence,
                &candidate.binding_alias,
                cfg_digest,
            )?;
            let mut new_messages = candidate.replacement;
            for idx in candidate.covered_prefix_len..messages.len() {
                let (Some(id), Some(orig_msg), Some(orig_prov), Some(orig_ev)) = (
                    items.get(idx),
                    messages.get(idx),
                    provenances.get(idx),
                    evidence.get(idx),
                ) else {
                    return Err(CompactionError::CandidateStale);
                };
                let mut msg = orig_msg.clone();
                strip_message_continuity(&mut msg);
                new_messages.push(NewMessage {
                    id: *id,
                    message: msg,
                    provenance: orig_prov.clone(),
                    evidence: MessageEvidence {
                        continuity: None,
                        disclosures: orig_ev.disclosures.clone(),
                    },
                });
            }
            let tx = TransitionConversation {
                operation_id: candidate.operation_id,
                expected: head.version.content_revision,
                successor: candidate.successor,
                messages: new_messages,
            };
            let res = store.transition(&mut writer, tx, &commit_wait);
            let _ = store.release_writer(writer);
            res.map_err(|err| CompactionError::Storage(err.to_string()))?;
            Ok::<_, CompactionError>(candidate.budget)
        })
        .await
        .map_err(|_| CompactionError::Storage("commit task failed".into()))?;

        match commit_res {
            Ok(budget) => {
                self.observer.record(CompactionEvent::CompactionApplied {
                    conversation,
                    from_segment,
                    to_segment: successor,
                    strategy: ContextStrategyKind::Manual,
                    before_tokens: budget.current_input_tokens,
                    after_tokens: budget.post_transition_input_tokens.unwrap_or(0),
                });
                Ok(ManualOutcome::Applied {
                    conversation,
                    from_segment,
                    to_segment: successor,
                    covered_prefix_len,
                })
            }
            Err(err) => {
                self.observer.record(CompactionEvent::CandidateInvalidated {
                    conversation,
                    reason: "manual_prefix_conflict",
                });
                Err(err)
            }
        }
    }

    async fn load_manual_request(
        &self,
        conversation: ConversationId,
        binding: north_inference_api::BindingDescriptor,
        cancellation: CancellationToken,
        wait: &Wait,
    ) -> Result<ContextPrepareRequest, CompactionError> {
        let store = Arc::clone(&self.store);
        let wait = wait.clone();
        let (head, items, messages, provenances, evidence) =
            tokio::task::spawn_blocking(move || {
                let head = store
                    .head(conversation, &wait)
                    .map_err(|err| CompactionError::Storage(err.to_string()))?
                    .ok_or_else(|| CompactionError::Storage("conversation not found".into()))?;
                let (items, messages, provenances, evidence) =
                    read_all_blocking(&store, &head, &wait)?;
                Ok::<_, CompactionError>((head, items, messages, provenances, evidence))
            })
            .await
            .map_err(|_| CompactionError::Storage("snapshot task failed".into()))??;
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
            output_reserve: None,
            reasoning_reserve: None,
            available_segment_records: None,
            cancellation,
            force: true,
        })
    }
}

type HistoryColumns = (
    Vec<north_conversations::ItemId>,
    Vec<norte_core::Message>,
    Vec<north_conversations::MessageProvenance>,
    Vec<MessageEvidence>,
);

fn read_all_blocking(
    store: &Arc<
        dyn north_conversations::ConversationStore<Writer = north_conversations::ConversationWriter>,
    >,
    head: &north_conversations::ConversationSnapshot,
    wait: &Wait,
) -> Result<HistoryColumns, CompactionError> {
    let limit = PageLimit::new(MANUAL_PAGE_SIZE)
        .map_err(|_| CompactionError::Storage("invalid page size".into()))?;
    let mut after = None;
    let mut items = Vec::new();
    let mut messages = Vec::new();
    let mut provenances = Vec::new();
    let mut evidence = Vec::new();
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
            .map_err(|err| CompactionError::Storage(err.to_string()))?;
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
