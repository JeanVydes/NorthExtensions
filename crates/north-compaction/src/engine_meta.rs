//! Applied-transition metadata and FIFO anti-storm cooldown helpers for
//! [`CompactionEngine`].

use crate::candidate::PrefixDigest;
use crate::engine::CompactionEngine;
use crate::engine_state::{EngineState, MAX_META_ENTRIES};
use crate::observe::CompactionEvent;
use north_agent_loop::{ContextStrategyKind, ContextTransition};
use north_conversations::{ConversationId, OperationId, SegmentId};
use std::time::Instant;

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
            (
                from_segment,
                t.strategy,
                t.budget.current_input_tokens,
                t.budget.post_transition_input_tokens.unwrap_or(0),
            ),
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
        let (from_segment, strategy, before_tokens, after_tokens) =
            meta.unwrap_or((successor, ContextStrategyKind::Boundary, 0, 0));
        self.observer.record(CompactionEvent::CompactionApplied {
            conversation,
            from_segment,
            to_segment: successor,
            strategy,
            before_tokens,
            after_tokens,
        });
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
}
