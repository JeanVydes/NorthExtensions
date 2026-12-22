//! Bounded candidate retention, in-flight deduplication, anti-storm
//! cooldowns, and applied-transition tracking for [`CompactionEngine`].

use crate::boundary::select_boundary;
use crate::candidate::{CompactionCandidate, PrefixDigest, compute_prefix_digest};
use crate::engine::CompactionEngine;
use crate::error::CompactionError;
use crate::observe::CompactionEvent;
use north_agent_loop::{
    ContextBudgetSnapshot, ContextPrepareRequest, ContextStrategyKind, ContextTransition,
};
use north_conversations::{ConversationId, OperationId, SegmentId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

/// Maximum tracked failure-cooldown and applied-op metadata entries.
pub(crate) const MAX_META_ENTRIES: usize = 512;

#[derive(Default)]
pub(crate) struct EngineState {
    pub(crate) ready: BTreeMap<ConversationId, CompactionCandidate>,
    pub(crate) ready_bytes: usize,
    pub(crate) in_flight: BTreeMap<ConversationId, (PrefixDigest, CancellationToken)>,
    pub(crate) in_flight_total: usize,
    pub(crate) active_by_conv: BTreeMap<ConversationId, usize>,
    pub(crate) failures: BTreeMap<(ConversationId, PrefixDigest), (u32, Instant)>,
    pub(crate) pending_meta: BTreeMap<OperationId, (SegmentId, ContextStrategyKind, u64, u64)>,
    pub(crate) applied_ops: BTreeSet<OperationId>,
}

impl CompactionEngine {
    pub(crate) fn maybe_spawn_background(
        self: &Arc<Self>,
        request: ContextPrepareRequest,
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
            if guard
                .ready
                .get(&request.conversation)
                .is_some_and(|c| c.prefix_digest == digest)
            {
                return;
            }
            if guard
                .in_flight
                .get(&request.conversation)
                .is_some_and(|(d, _)| *d == digest)
            {
                return;
            }
            if self.is_cooling_down(&guard, request.conversation, digest) {
                return;
            }
            let per_conv = guard
                .active_by_conv
                .get(&request.conversation)
                .copied()
                .unwrap_or(0);
            if guard.in_flight_total >= self.config.max_concurrent_preparations.get()
                || per_conv >= self.config.max_preparations_per_conversation.get()
            {
                return;
            }
            guard.in_flight_total = guard.in_flight_total.saturating_add(1);
            *guard
                .active_by_conv
                .entry(request.conversation)
                .or_default() = per_conv.saturating_add(1);
            guard
                .in_flight
                .insert(request.conversation, (digest, child_cancel.clone()));
        }
        self.observer.record(CompactionEvent::PreparationStarted {
            conversation: request.conversation,
            segment: request.segment_id,
            covered_prefix_len: boundary.covered_prefix_len,
            budget,
        });
        self.spawn_bg(request, digest, child_cancel);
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
        guard.in_flight_total = guard.in_flight_total.saturating_sub(1);
        if let Some(count) = guard.active_by_conv.get_mut(&conversation) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.active_by_conv.remove(&conversation);
            }
        }
        guard.in_flight.remove(&conversation);
        match result {
            Ok(candidate) => self.store_ready_locked(&mut guard, candidate),
            Err(_) => Self::record_failure_locked(&mut guard, conversation, digest),
        }
    }

    pub(crate) fn store_ready_locked(
        &self,
        guard: &mut EngineState,
        candidate: CompactionCandidate,
    ) {
        if let Some(prev) = guard.ready.remove(&candidate.conversation) {
            guard.ready_bytes = guard.ready_bytes.saturating_sub(prev.retained_bytes);
        }
        while !guard.ready.is_empty()
            && (guard.ready.len() >= self.config.max_retained_candidates.get()
                || guard.ready_bytes.saturating_add(candidate.retained_bytes)
                    > self.config.max_retained_bytes.get())
        {
            let Some(oldest) = guard.ready.keys().next().copied() else {
                break;
            };
            if let Some(evicted) = guard.ready.remove(&oldest) {
                guard.ready_bytes = guard.ready_bytes.saturating_sub(evicted.retained_bytes);
            }
        }
        if candidate.retained_bytes <= self.config.max_retained_bytes.get() {
            guard.ready_bytes = guard.ready_bytes.saturating_add(candidate.retained_bytes);
            guard.ready.insert(candidate.conversation, candidate);
        }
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
            cand
        };
        self.check_and_convert(cand, req, "prefix_or_policy_changed")
    }

    fn check_and_convert(
        &self,
        cand: CompactionCandidate,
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
                req.binding.alias.as_str(),
                self.config.policy_digest,
            )
            .is_ok()
        {
            let transition = cand.into_transition(req.content_revision);
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.pending_meta.len() >= MAX_META_ENTRIES
                && let Some(first) = guard.pending_meta.keys().next().copied()
            {
                guard.pending_meta.remove(&first);
            }
            guard.pending_meta.insert(
                transition.operation_id,
                (
                    req.segment_id,
                    transition.strategy,
                    transition.budget.current_input_tokens,
                    transition.budget.post_transition_input_tokens.unwrap_or(0),
                ),
            );
            return Some(transition);
        }
        self.observer.record(CompactionEvent::CandidateInvalidated {
            conversation: req.conversation,
            reason,
        });
        None
    }
}
