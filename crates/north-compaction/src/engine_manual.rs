//! Manual compaction entrypoint reusing the exact same preparation and
//! validation pipeline as automatic boundary and background strategies.

use crate::candidate::strip_message_continuity;
use crate::engine::CompactionEngine;
pub use crate::engine_manual_io::ManualOutcome;
use crate::engine_manual_io::{AcquireOutcome, read_all_blocking, release_writer};
use crate::error::CompactionError;
use crate::infer::resolve_binding;
use crate::observe::CompactionEvent;
use north_agent_loop::ContextStrategyKind;
use north_conversations::{
    ConversationId, ConversationWriter, MessageEvidence, NewMessage, TransitionConversation, Wait,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct ManualSlotGuard<'a> {
    engine: &'a CompactionEngine,
    conversation: ConversationId,
}

impl Drop for ManualSlotGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .engine
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active_manual = guard.active_manual.saturating_sub(1);
        if let Some(count) = guard.active_by_conv.get_mut(&self.conversation) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.active_by_conv.remove(&self.conversation);
            }
        }
    }
}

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
        let _slot = self.acquire_manual_slot(conversation)?;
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
        let maybe_writer = match self.try_acquire_tracked(conversation).await {
            Ok(outcome) => outcome,
            Err(err) => {
                if let Some(ref usage) = candidate.compaction_usage {
                    self.record_unaccounted_usage(conversation, usage);
                }
                let reason = match err {
                    CompactionError::Cancelled | CompactionError::ShuttingDown => "cancelled",
                    CompactionError::TimedOut => "timeout",
                    _ => "manual_acquire_failed",
                };
                self.observer.record(CompactionEvent::CandidateInvalidated {
                    conversation,
                    reason,
                });
                return Err(err);
            }
        };
        let writer = match maybe_writer {
            AcquireOutcome::Acquired(writer) => writer,
            AcquireOutcome::Absent => {
                if let Some(ref usage) = candidate.compaction_usage {
                    self.record_unaccounted_usage(conversation, usage);
                }
                return Err(CompactionError::Storage("conversation not found".into()));
            }
            AcquireOutcome::Busy => {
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
            }
        };
        let candidate_usage = candidate.compaction_usage.clone();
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
                    if let Some(ref usage) = prev.compaction_usage
                        && let Some(evicted) =
                            Self::record_unaccounted_usage_locked(&mut guard, conversation, usage)
                    {
                        self.observer.record_evicted_unaccounted(&evicted);
                    }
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
                if let Some(ref usage) = candidate_usage {
                    self.record_unaccounted_usage(conversation, usage);
                }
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

    fn acquire_manual_slot(
        &self,
        conversation: ConversationId,
    ) -> Result<ManualSlotGuard<'_>, CompactionError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.shutdown.is_cancelled() {
            return Err(CompactionError::ShuttingDown);
        }
        let total_active = guard.in_flight.len().saturating_add(guard.active_manual);
        let per_conv = guard
            .active_by_conv
            .get(&conversation)
            .copied()
            .unwrap_or(0);
        if total_active >= self.config.max_concurrent_preparations.get()
            || per_conv >= self.config.max_preparations_per_conversation.get()
        {
            return Err(CompactionError::Capacity(
                "concurrent compaction preparation limit reached".into(),
            ));
        }
        guard.active_manual = guard.active_manual.saturating_add(1);
        *guard.active_by_conv.entry(conversation).or_default() = per_conv.saturating_add(1);
        Ok(ManualSlotGuard {
            engine: self,
            conversation,
        })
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
        let budget = candidate.budget;
        let task = {
            let _guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                release_writer(store.as_ref(), writer);
                return Err(CompactionError::ShuttingDown);
            }
            self.tasks.spawn_blocking(move || {
                let prepared = (|| -> Result<TransitionConversation, CompactionError> {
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
                    Ok(TransitionConversation {
                        operation_id: candidate.operation_id,
                        expected: head.version.content_revision,
                        successor: candidate.successor,
                        messages: new_messages,
                    })
                })();
                let tx = match prepared {
                    Ok(tx) => tx,
                    Err(error) => {
                        release_writer(store.as_ref(), writer);
                        return Err(error);
                    }
                };
                let res = store.transition(&mut writer, tx, &wait);
                // Always release the writer; once `transition` has durably
                // committed, never report failure or skip applied cleanup.
                release_writer(store.as_ref(), writer);
                res.map_err(|_| CompactionError::Storage("transition failed".into()))?;
                Ok(budget)
            })
        };
        task.await
            .map_err(|_| CompactionError::Storage("commit task failed".into()))?
    }
}
