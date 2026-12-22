//! Manual compaction entrypoint reusing the exact same preparation and
//! validation pipeline as automatic boundary and background strategies.

use crate::candidate::strip_message_continuity;
use crate::engine::CompactionEngine;
pub use crate::engine_manual_io::ManualOutcome;
use crate::engine_manual_io::read_all_blocking;
use crate::error::CompactionError;
use crate::infer::resolve_binding;
use crate::observe::CompactionEvent;
use north_agent_loop::{ContextPrepareRequest, ContextStrategyKind};
use north_conversations::{
    ConversationId, ConversationWriter, MessageEvidence, NewMessage, TransitionConversation, Wait,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

impl CompactionEngine {
    /// Explicitly prepares and applies (or queues if busy) a manual compaction
    /// using the shared pipeline.
    ///
    /// # Errors
    /// Returns a typed [`CompactionError`] on shutdown, capacity, stale prefix,
    /// inference failure, insufficient reduction, or storage error.
    #[allow(
        clippy::too_many_lines,
        reason = "manual compaction tracks blocking work with shutdown and acquires writer only around commit"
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
        let linked = self.shutdown.child_token();
        let wait = Wait::with_cancellation(self.config.preparation_timeout, linked.clone());
        let snapshot_req = self
            .load_manual_request(conversation, binding, cancellation.clone(), &wait)
            .await?;
        let candidate = tokio::select! {
            biased;
            () = self.shutdown.cancelled() => return Err(CompactionError::ShuttingDown),
            res = self.prepare_candidate(&snapshot_req, ContextStrategyKind::Manual, None, &cancellation) => res?,
        };
        let (from_segment, successor, covered_prefix_len) = (
            candidate.segment_id,
            candidate.successor,
            candidate.covered_prefix_len,
        );
        let op_id = candidate.operation_id;
        let maybe_writer = self.try_acquire_tracked(conversation).await?;
        let Some(writer) = maybe_writer else {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                return Err(CompactionError::ShuttingDown);
            }
            if !self.store_ready_locked(&mut guard, candidate) {
                return Err(CompactionError::Capacity(
                    "manual candidate exceeds max_retained_bytes".into(),
                ));
            }
            Self::cancel_conversation_locked(&mut guard, conversation);
            return Ok(ManualOutcome::Prepared {
                conversation,
                successor,
                covered_prefix_len,
            });
        };
        let commit_wait = Wait::with_cancellation(self.config.preparation_timeout, linked);
        match self
            .commit_manual_locked(conversation, writer, candidate, commit_wait)
            .await
        {
            Ok(budget) => {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(prev) = guard.ready.remove(&conversation) {
                    guard.ready_bytes = guard.ready_bytes.saturating_sub(prev.retained_bytes);
                    guard.ready_order.retain(|id| *id != conversation);
                }
                Self::cancel_conversation_locked(&mut guard, conversation);
                Self::record_applied_locked(&mut guard, op_id);
                drop(guard);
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
                let reason = match err {
                    CompactionError::CandidateStale => "manual_prefix_conflict",
                    CompactionError::Cancelled | CompactionError::ShuttingDown => "cancelled",
                    CompactionError::TimedOut => "timeout",
                    _ => "manual_commit_failed",
                };
                self.observer.record(CompactionEvent::CandidateInvalidated {
                    conversation,
                    reason,
                });
                Err(err)
            }
        }
    }

    async fn try_acquire_tracked(
        &self,
        conversation: ConversationId,
    ) -> Result<Option<ConversationWriter>, CompactionError> {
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
            Ok(writer) => Ok(writer),
            Err(north_conversations::StoreError::TimedOut) => Ok(None),
            Err(_) => Err(CompactionError::Storage("writer acquire failed".into())),
        }
    }

    async fn commit_manual_locked(
        &self,
        conversation: ConversationId,
        mut writer: ConversationWriter,
        candidate: crate::candidate::CompactionCandidate,
        wait: Wait,
    ) -> Result<north_agent_loop::ContextBudgetSnapshot, CompactionError> {
        let store = Arc::clone(&self.store);
        let cfg_digest = self.config.policy_digest;
        let task = {
            let _guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                let _ = store.release_writer(writer);
                return Err(CompactionError::ShuttingDown);
            }
            self.tasks.spawn_blocking(move || {
                let head = store
                    .head(conversation, &wait)
                    .map_err(|_| CompactionError::Storage("head failed".into()))?
                    .ok_or_else(|| CompactionError::Storage("missing head".into()))?;
                let (items, messages, provenances, evidence) =
                    read_all_blocking(&store, &head, &wait)?;
                candidate.validate_against(
                    conversation,
                    head.segment_id,
                    &items,
                    &messages,
                    &provenances,
                    &evidence,
                    None,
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
                let res = store.transition(&mut writer, tx, &wait);
                // Always attempt writer release; once `transition` has durably
                // committed, never report failure or skip applied cleanup.
                let _ = store.release_writer(writer);
                res.map_err(|_| CompactionError::Storage("transition failed".into()))?;
                Ok::<_, CompactionError>(candidate.budget)
            })
        };
        task.await
            .map_err(|_| CompactionError::Storage("commit task failed".into()))?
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
