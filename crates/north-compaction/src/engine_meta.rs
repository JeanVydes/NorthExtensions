//! Applied-transition metadata, unaccounted usage tracking, and FIFO
//! anti-storm cooldown helpers for [`CompactionEngine`].

use crate::budget::{estimate_messages_tokens, evaluate_budget};
use crate::candidate::{CompactionCandidate, PrefixDigest};
use crate::engine::CompactionEngine;
use crate::engine_state::{EngineState, MAX_META_ENTRIES};
use crate::observe::{CompactionEvent, fold_usage};
use norte_core::{Message, Usage};
use north_agent_loop::{
    ContextManagerError, ContextPrepareRequest, ContextStrategyKind, ContextTransition,
};
use north_conversations::{ConversationId, OperationId, SegmentId};
use std::time::Instant;

/// Pending transition metadata tracked until `notify_applied` or `notify_rejected`.
pub(crate) struct PendingMeta {
    pub from_segment: SegmentId,
    pub strategy: ContextStrategyKind,
    pub before_tokens: u64,
    pub after_tokens: u64,
    pub usage: Option<Usage>,
}

impl CompactionEngine {
    pub(crate) fn record_pending_meta(&self, from_segment: SegmentId, t: &ContextTransition) {
        let mut g = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while g.pending_meta.len() >= MAX_META_ENTRIES {
            let Some(oldest) = g.pending_order.pop_front() else {
                break;
            };
            g.pending_meta.remove(&oldest);
        }
        g.pending_order.push_back(t.operation_id);
        g.pending_meta.insert(
            t.operation_id,
            PendingMeta {
                from_segment,
                strategy: t.strategy,
                before_tokens: t.budget.current_input_tokens,
                after_tokens: t.budget.post_transition_input_tokens.unwrap_or(0),
                usage: t.compaction_usage.clone(),
            },
        );
    }

    pub(crate) fn record_applied_locked(guard: &mut EngineState, operation_id: OperationId) {
        while guard.applied_ops.len() >= MAX_META_ENTRIES {
            let Some(oldest) = guard.applied_order.pop_front() else {
                break;
            };
            guard.applied_ops.remove(&oldest);
        }
        guard.applied_order.push_back(operation_id);
        guard.applied_ops.insert(operation_id);
    }

    pub(crate) fn record_applied(
        &self,
        conversation: ConversationId,
        operation_id: OperationId,
        successor: SegmentId,
    ) {
        let meta = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::record_applied_locked(&mut guard, operation_id);
            guard.pending_order.retain(|id| *id != operation_id);
            guard.pending_meta.remove(&operation_id)
        };
        let (from_segment, strategy, before_tokens, after_tokens) = meta
            .map_or((successor, ContextStrategyKind::Boundary, 0, 0), |m| {
                (m.from_segment, m.strategy, m.before_tokens, m.after_tokens)
            });
        self.observer.record(CompactionEvent::CompactionApplied {
            conversation,
            from_segment,
            to_segment: successor,
            strategy,
            before_tokens,
            after_tokens,
        });
    }

    pub(crate) fn record_rejected(
        &self,
        conversation: ConversationId,
        operation_id: OperationId,
        reason: &ContextManagerError,
    ) {
        let evicted = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.pending_order.retain(|id| *id != operation_id);
            if let Some(meta) = guard.pending_meta.remove(&operation_id)
                && let Some(usage) = meta.usage
            {
                Self::record_unaccounted_usage_locked(&mut guard, conversation, &usage)
            } else {
                None
            }
        };
        if let Some(evicted) = evicted {
            self.observer.record_evicted_unaccounted(&evicted);
        }
        self.observer.record(CompactionEvent::CandidateInvalidated {
            conversation,
            reason: match reason {
                ContextManagerError::CandidateStale => "stale_at_commit",
                ContextManagerError::Conflict => "conflict_at_commit",
                _ => "rejected_at_commit",
            },
        });
    }

    pub(crate) fn record_unaccounted_usage_locked(
        guard: &mut EngineState,
        conversation: ConversationId,
        usage: &Usage,
    ) -> Option<Usage> {
        let mut evicted_total: Option<Usage> = None;
        if !guard.unaccounted_usage.contains_key(&conversation) {
            while guard.unaccounted_usage.len() >= MAX_META_ENTRIES {
                let Some(oldest) = guard.unaccounted_order.pop_front() else {
                    break;
                };
                if let Some(evicted) = guard.unaccounted_usage.remove(&oldest) {
                    let acc = evicted_total.get_or_insert_with(Usage::default);
                    fold_usage(acc, &evicted);
                }
            }
            guard.unaccounted_order.push_back(conversation);
        }
        let acc = guard.unaccounted_usage.entry(conversation).or_default();
        fold_usage(acc, usage);
        evicted_total
    }

    pub(crate) fn record_unaccounted_usage(&self, conversation: ConversationId, usage: &Usage) {
        let evicted = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::record_unaccounted_usage_locked(&mut guard, conversation, usage)
        };
        if let Some(evicted) = evicted {
            self.observer.record_evicted_unaccounted(&evicted);
        }
    }

    /// Drains any compaction inference usage incurred for `conversation` from
    /// discarded, invalidated, evicted, rejected, or failed preparations.
    #[must_use]
    pub fn take_unaccounted_usage(&self, conversation: ConversationId) -> Option<Usage> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.unaccounted_order.retain(|id| *id != conversation);
        guard.unaccounted_usage.remove(&conversation)
    }

    pub(crate) fn is_cooling_down(
        &self,
        g: &EngineState,
        c: ConversationId,
        d: PrefixDigest,
    ) -> bool {
        g.failures.get(&(c, d)).is_some_and(|(n, t)| {
            *n >= self.config.max_attempts.get() && t.elapsed() < self.config.retry_cooldown
        })
    }

    pub(crate) fn record_failure_locked(g: &mut EngineState, c: ConversationId, d: PrefixDigest) {
        let key = (c, d);
        if !g.failures.contains_key(&key) {
            while g.failures.len() >= MAX_META_ENTRIES {
                let Some(oldest) = g.failure_order.pop_front() else {
                    break;
                };
                g.failures.remove(&oldest);
            }
            g.failure_order.push_back(key);
        }
        let e = g.failures.entry(key).or_insert((0, Instant::now()));
        e.0 = e.0.saturating_add(1);
        e.1 = Instant::now();
    }

    pub(crate) fn check_and_convert(
        &self,
        mut cand: CompactionCandidate,
        req: &ContextPrepareRequest,
        reason: &'static str,
    ) -> Option<ContextTransition> {
        if cand
            .validate_against(
                req.conversation,
                req.segment_id,
                &req.item_ids,
                &req.messages,
                &req.provenances,
                &req.evidence,
                Some(req.binding.alias.as_str()),
                self.config.policy_digest,
            )
            .is_ok()
        {
            let mut live_budget = evaluate_budget(&self.config, req);
            let projected: Vec<Message> = cand
                .replacement
                .iter()
                .map(|m| m.message.clone())
                .chain(
                    req.messages
                        .get(cand.covered_prefix_len..)
                        .unwrap_or(&[])
                        .iter()
                        .cloned(),
                )
                .collect();
            let live_post = estimate_messages_tokens(
                &self.config,
                req.instructions_bytes,
                req.tools_bytes,
                &projected,
            );
            let live_pre_est = estimate_messages_tokens(
                &self.config,
                req.instructions_bytes,
                req.tools_bytes,
                &req.messages,
            );
            let fits_ceiling = live_budget
                .effective_input_budget
                .is_none_or(|cap| live_post <= cap);
            let reduces = live_post < live_pre_est || live_post < live_budget.current_input_tokens;
            if fits_ceiling && reduces {
                live_budget.post_transition_input_tokens = Some(live_post);
                cand.budget = live_budget;
                let transition = cand.into_transition(req.content_revision);
                self.record_pending_meta(req.segment_id, &transition);
                return Some(transition);
            }
        }
        if let Some(ref usage) = cand.compaction_usage {
            self.record_unaccounted_usage(req.conversation, usage);
        }
        self.observer.record(CompactionEvent::CandidateInvalidated {
            conversation: req.conversation,
            reason,
        });
        None
    }
}
