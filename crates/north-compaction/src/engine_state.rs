//! Bounded FIFO candidate retention, keyed in-flight tracking, anti-storm
//! cooldowns, and shutdown-safe spawning for [`CompactionEngine`].

use crate::boundary::select_boundary;
use crate::candidate::{CompactionCandidate, PrefixDigest, compute_prefix_digest};
use crate::engine::CompactionEngine;
use crate::engine_meta::PendingMeta;
use crate::error::CompactionError;
use crate::observe::CompactionEvent;
use norte_core::Usage;
use north_agent_loop::{
    ContextBudgetSnapshot, ContextPrepareRequest, ContextStrategyKind, ContextTransition,
};
use north_conversations::{ConversationId, OperationId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

/// Maximum tracked failure-cooldown and applied-op metadata entries.
pub(crate) const MAX_META_ENTRIES: usize = 512;

#[derive(Default)]
pub(crate) struct EngineState {
    pub(crate) ready: BTreeMap<ConversationId, CompactionCandidate>,
    pub(crate) ready_order: VecDeque<ConversationId>,
    pub(crate) ready_bytes: usize,
    pub(crate) in_flight: BTreeMap<(ConversationId, PrefixDigest), CancellationToken>,
    pub(crate) active_manual: usize,
    pub(crate) active_by_conv: BTreeMap<ConversationId, usize>,
    pub(crate) failures: BTreeMap<(ConversationId, PrefixDigest), (u32, Instant)>,
    pub(crate) failure_order: VecDeque<(ConversationId, PrefixDigest)>,
    pub(crate) pending_meta: BTreeMap<OperationId, PendingMeta>,
    pub(crate) pending_order: VecDeque<OperationId>,
    pub(crate) applied_ops: BTreeSet<OperationId>,
    pub(crate) applied_order: VecDeque<OperationId>,
    pub(crate) unaccounted_usage: BTreeMap<ConversationId, Usage>,
    pub(crate) unaccounted_order: VecDeque<ConversationId>,
}

impl CompactionEngine {
    pub(crate) fn maybe_spawn_background(
        self: &Arc<Self>,
        request: &ContextPrepareRequest,
        budget: ContextBudgetSnapshot,
    ) {
        let Some(boundary) = select_boundary(&request.messages, self.config.keep_recent_messages)
        else {
            return;
        };
        let Ok(digest) = compute_prefix_digest(
            request.conversation,
            request.segment_id,
            boundary.covered_prefix_len,
            &request.item_ids,
            &request.messages,
            &request.provenances,
            &request.evidence,
        ) else {
            return;
        };
        let child_cancel = CancellationToken::new();
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.shutdown.is_cancelled() {
                return;
            }
            // Prevent redundant background LLM calls on every turn between
            // prepare_at (70%) and apply_at (90%) when a valid ready candidate
            // already covers a prefix of this segment or a preparation is
            // already in flight for this conversation.
            if let Some(existing) = guard.ready.get(&request.conversation)
                && existing
                    .validate_against(
                        request.conversation,
                        request.segment_id,
                        &request.item_ids,
                        &request.messages,
                        &request.provenances,
                        &request.evidence,
                        Some(request.binding.alias.as_str()),
                        self.config.policy_digest,
                    )
                    .is_ok()
            {
                return;
            }
            let key = (request.conversation, digest);
            let per_conv = guard
                .active_by_conv
                .get(&request.conversation)
                .copied()
                .unwrap_or(0);
            let total_active = guard.in_flight.len().saturating_add(guard.active_manual);
            if per_conv > 0
                || guard.in_flight.contains_key(&key)
                || self.is_cooling_down(&guard, request.conversation, digest)
                || total_active >= self.config.max_concurrent_preparations.get()
                || per_conv >= self.config.max_preparations_per_conversation.get()
            {
                return;
            }
            *guard
                .active_by_conv
                .entry(request.conversation)
                .or_default() = per_conv.saturating_add(1);
            guard.in_flight.insert(key, child_cancel.clone());
            // Register task with TaskTracker BEFORE dropping state lock so
            // shutdown() cannot observe an empty tracker mid-admission.
            self.spawn_bg(request.clone(), digest, child_cancel);
        }
        self.observer.record(CompactionEvent::PreparationStarted {
            conversation: request.conversation,
            segment: request.segment_id,
            covered_prefix_len: boundary.covered_prefix_len,
            budget,
        });
    }

    pub(crate) fn finish_background(
        &self,
        conversation: ConversationId,
        digest: PrefixDigest,
        result: Result<CompactionCandidate, CompactionError>,
    ) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight.remove(&(conversation, digest));
        if let Some(count) = guard.active_by_conv.get_mut(&conversation) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.active_by_conv.remove(&conversation);
            }
        }
        match result {
            Ok(candidate) => {
                let _ = self.store_ready_locked(&mut guard, candidate);
            }
            Err(CompactionError::Cancelled | CompactionError::ShuttingDown) => {}
            Err(_) => Self::record_failure_locked(&mut guard, conversation, digest),
        }
    }

    pub(crate) fn store_ready_locked(
        &self,
        guard: &mut EngineState,
        candidate: CompactionCandidate,
    ) -> bool {
        if candidate.retained_bytes > self.config.max_retained_bytes.get() {
            if let Some(ref usage) = candidate.compaction_usage
                && let Some(evicted) =
                    Self::record_unaccounted_usage_locked(guard, candidate.conversation, usage)
            {
                self.observer.record_evicted_unaccounted(&evicted);
            }
            self.observer.record(CompactionEvent::CandidateInvalidated {
                conversation: candidate.conversation,
                reason: "exceeds_max_retained_bytes",
            });
            return false;
        }
        if let Some(prev) = guard.ready.remove(&candidate.conversation) {
            guard.ready_bytes = guard.ready_bytes.saturating_sub(prev.retained_bytes);
            guard.ready_order.retain(|id| *id != candidate.conversation);
            if let Some(ref usage) = prev.compaction_usage
                && let Some(evicted) =
                    Self::record_unaccounted_usage_locked(guard, prev.conversation, usage)
            {
                self.observer.record_evicted_unaccounted(&evicted);
            }
        }
        while !guard.ready.is_empty()
            && (guard.ready.len() >= self.config.max_retained_candidates.get()
                || guard.ready_bytes.saturating_add(candidate.retained_bytes)
                    > self.config.max_retained_bytes.get())
        {
            let Some(oldest) = guard.ready_order.pop_front() else {
                break;
            };
            if let Some(evicted) = guard.ready.remove(&oldest) {
                guard.ready_bytes = guard.ready_bytes.saturating_sub(evicted.retained_bytes);
                if let Some(ref usage) = evicted.compaction_usage
                    && let Some(lost) =
                        Self::record_unaccounted_usage_locked(guard, evicted.conversation, usage)
                {
                    self.observer.record_evicted_unaccounted(&lost);
                }
            }
        }
        let conv = candidate.conversation;
        guard.ready_bytes = guard.ready_bytes.saturating_add(candidate.retained_bytes);
        guard.ready_order.push_back(conv);
        guard.ready.insert(conv, candidate);
        true
    }

    pub(crate) fn cancel_conversation_locked(
        guard: &mut EngineState,
        conversation: ConversationId,
    ) -> bool {
        let mut cancelled = false;
        for ((conv, _), token) in &guard.in_flight {
            if *conv == conversation {
                token.cancel();
                cancelled = true;
            }
        }
        cancelled
    }

    pub(crate) fn take_ready_if_manual(
        &self,
        req: &ContextPrepareRequest,
    ) -> Option<ContextTransition> {
        let cand = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !guard
                .ready
                .get(&req.conversation)
                .is_some_and(|c| c.strategy == ContextStrategyKind::Manual)
            {
                return None;
            }
            let cand = guard.ready.remove(&req.conversation)?;
            guard.ready_bytes = guard.ready_bytes.saturating_sub(cand.retained_bytes);
            guard.ready_order.retain(|id| *id != req.conversation);
            cand
        };
        self.check_and_convert(cand, req, "stale_manual_candidate")
    }

    pub(crate) fn take_valid_ready(
        &self,
        req: &ContextPrepareRequest,
    ) -> Option<ContextTransition> {
        let cand = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cand = guard.ready.remove(&req.conversation)?;
            guard.ready_bytes = guard.ready_bytes.saturating_sub(cand.retained_bytes);
            guard.ready_order.retain(|id| *id != req.conversation);
            cand
        };
        self.check_and_convert(cand, req, "prefix_or_policy_changed")
    }
}
