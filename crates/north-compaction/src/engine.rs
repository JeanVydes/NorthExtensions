//! Shared compaction pipeline owning bounded background preparations,
//! candidate retention, anti-storm cooldowns, and clean shutdown.
//!
//! No mutex is ever held across an `.await`. No `ConversationWriter` is ever
//! acquired or held during compaction inference.

use crate::budget::{evaluate_budget, reached, threshold_bps};
use crate::candidate::PrefixDigest;
use crate::config::{BackgroundFallback, CompactionConfig, StrategyMode};
use crate::engine_state::EngineState;
use crate::error::CompactionError;
use crate::observe::{CompactionEvent, CompactionStatus, Observer};
use north_agent_loop::{
    ContextBudgetSnapshot, ContextPrepareRequest, ContextStrategyKind, ContextTransition,
};
use north_conversations::{ConversationId, ConversationStore, ConversationWriter};
use north_extension_api::ExtensionId;
use north_inference_api::{InferenceService, ModelCatalog};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Core shared engine powering boundary, background seamless, and manual
/// compaction through one identical preparation and validation pipeline.
pub struct CompactionEngine {
    pub(crate) config: CompactionConfig,
    pub(crate) origin: ExtensionId,
    pub(crate) store: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    pub(crate) models: Arc<dyn ModelCatalog>,
    pub(crate) inference: Arc<dyn InferenceService>,
    pub(crate) observer: Observer,
    pub(crate) state: Mutex<EngineState>,
    pub(crate) shutdown: CancellationToken,
    pub(crate) tasks: TaskTracker,
}

impl CompactionEngine {
    /// Creates a new compaction engine with validated configuration.
    #[must_use]
    pub fn new(
        config: CompactionConfig,
        origin: ExtensionId,
        store: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
        models: Arc<dyn ModelCatalog>,
        inference: Arc<dyn InferenceService>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            origin,
            store,
            models,
            inference,
            observer: Observer::new(),
            state: Mutex::new(EngineState::default()),
            shutdown: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
    }

    /// Evaluates one safe-boundary request from `north-agent-loop`.
    ///
    /// # Errors
    /// Returns a typed [`CompactionError`] only when compaction is required and
    /// fails under the configured policy.
    pub async fn evaluate_boundary(
        self: &Arc<Self>,
        request: ContextPrepareRequest,
    ) -> Result<Option<ContextTransition>, CompactionError> {
        if self.shutdown.is_cancelled() {
            return Err(CompactionError::ShuttingDown);
        }
        if let Some(manual) = self.take_ready_if_manual(&request) {
            return Ok(Some(manual));
        }
        let budget = evaluate_budget(&self.config, &request);
        if !self.config.enabled && !request.force {
            if request.continuity_token_count > request.max_continuity_tokens {
                return Err(CompactionError::BudgetExceeded(
                    "conversation continuity tokens exceed inference limit while compaction is disabled".into(),
                ));
            }
            if budget.utilization_bps.is_some_and(|bps| bps >= 10_000) {
                return Err(CompactionError::BudgetExceeded(
                    "context exceeds effective model input budget while compaction is disabled"
                        .into(),
                ));
            }
            return Ok(None);
        }
        let conv_alias = Some(request.binding.alias.as_str().to_owned());
        if request.force {
            let cand = self
                .prepare_candidate(
                    &request,
                    ContextStrategyKind::Manual,
                    conv_alias,
                    &request.cancellation,
                )
                .await?;
            let t = cand.into_transition(request.content_revision);
            self.record_pending_meta(request.segment_id, &t);
            return Ok(Some(t));
        }
        match self.config.strategy {
            StrategyMode::Boundary => {
                if !reached(&budget, threshold_bps(self.config.boundary_trigger_at)) {
                    return Ok(None);
                }
                let cand = match self
                    .prepare_candidate(
                        &request,
                        ContextStrategyKind::Boundary,
                        conv_alias,
                        &request.cancellation,
                    )
                    .await
                {
                    Ok(cand) => cand,
                    Err(CompactionError::NoSafeBoundary) => {
                        if budget.utilization_bps.is_some_and(|bps| bps >= 10_000)
                            || request.continuity_token_count > request.max_continuity_tokens
                        {
                            return Err(CompactionError::BudgetExceeded(
                                "context reached effective limit with no safe compaction boundary"
                                    .into(),
                            ));
                        }
                        return Ok(None);
                    }
                    Err(err) => return Err(err),
                };
                let t = cand.into_transition(request.content_revision);
                self.record_pending_meta(request.segment_id, &t);
                Ok(Some(t))
            }
            StrategyMode::Background => self.evaluate_background(request, budget).await,
        }
    }

    async fn evaluate_background(
        self: &Arc<Self>,
        request: ContextPrepareRequest,
        budget: ContextBudgetSnapshot,
    ) -> Result<Option<ContextTransition>, CompactionError> {
        let apply_hit = reached(&budget, threshold_bps(self.config.apply_at));
        let prepare_hit = reached(&budget, threshold_bps(self.config.prepare_at));
        if apply_hit {
            if let Some(transition) = self.take_valid_ready(&request) {
                return Ok(Some(transition));
            }
            return self.run_fallback(&request, &budget).await;
        }
        if prepare_hit {
            self.maybe_spawn_background(&request, budget);
        }
        Ok(None)
    }

    async fn run_fallback(
        self: &Arc<Self>,
        request: &ContextPrepareRequest,
        budget: &ContextBudgetSnapshot,
    ) -> Result<Option<ContextTransition>, CompactionError> {
        let fallback = self.config.fallback;
        let label = match fallback {
            BackgroundFallback::Boundary => "boundary",
            BackgroundFallback::Fail => "fail",
            BackgroundFallback::Defer => "defer",
        };
        self.observer.record(CompactionEvent::FallbackExecuted {
            conversation: request.conversation,
            fallback: label,
        });
        match fallback {
            BackgroundFallback::Boundary => {
                let cand = match self
                    .prepare_candidate(
                        request,
                        ContextStrategyKind::Boundary,
                        Some(request.binding.alias.as_str().to_owned()),
                        &request.cancellation,
                    )
                    .await
                {
                    Ok(cand) => cand,
                    Err(CompactionError::NoSafeBoundary) => {
                        if budget.utilization_bps.is_some_and(|bps| bps >= 10_000)
                            || request.continuity_token_count > request.max_continuity_tokens
                        {
                            return Err(CompactionError::BudgetExceeded(
                                "context reached effective limit with no safe compaction boundary"
                                    .into(),
                            ));
                        }
                        return Ok(None);
                    }
                    Err(err) => return Err(err),
                };
                let t = cand.into_transition(request.content_revision);
                self.record_pending_meta(request.segment_id, &t);
                Ok(Some(t))
            }
            BackgroundFallback::Fail => Err(CompactionError::BudgetExceeded(
                "background candidate unavailable at apply_at".into(),
            )),
            BackgroundFallback::Defer => {
                // Never silently defer past 100% effective input capacity or
                // continuity ceiling; below ceiling, ensure a background
                // preparation is spawned if none is active/ready.
                if budget.utilization_bps.is_some_and(|bps| bps >= 10_000)
                    || request.continuity_token_count > request.max_continuity_tokens
                {
                    return Err(CompactionError::BudgetExceeded(
                        "context reached effective limit while deferred".into(),
                    ));
                }
                self.maybe_spawn_background(request, *budget);
                Ok(None)
            }
        }
    }

    /// Cancels all in-flight background preparations for `conversation`
    /// without touching any active Agent Loop run (C9-W21).
    #[must_use]
    pub fn cancel_preparation(&self, conversation: ConversationId) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::cancel_conversation_locked(&mut guard, conversation)
    }

    /// Returns a bounded prompt-free observability snapshot.
    #[must_use]
    pub fn status(&self) -> CompactionStatus {
        let (active, ready, ready_bytes, pending_unaccounted) = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut pending = norte_core::Usage::default();
            for usage in guard.unaccounted_usage.values() {
                crate::observe::fold_usage(&mut pending, usage);
            }
            (
                guard.in_flight.len(),
                guard.ready.len(),
                guard.ready_bytes,
                pending,
            )
        };
        self.observer
            .snapshot(active, ready, ready_bytes, pending_unaccounted)
    }

    /// Stops new admissions, cancels all owned background preparations, and
    /// awaits their exit cleanly (C9-W22).
    pub async fn shutdown(&self) {
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.shutdown.cancel();
            for token in guard.in_flight.values() {
                token.cancel();
            }
            self.tasks.close();
            let _ = &mut *guard;
        }
        self.tasks.wait().await;
    }

    pub(crate) fn spawn_bg(
        self: &Arc<Self>,
        request: ContextPrepareRequest,
        digest: PrefixDigest,
        child_cancel: CancellationToken,
    ) {
        let engine = Arc::clone(self);
        let conv = request.conversation;
        let shutdown = self.shutdown.clone();
        self.tasks.spawn(async move {
            let cancel = child_cancel.clone();
            let res = tokio::select! {
                biased;
                () = shutdown.cancelled() => Err(CompactionError::ShuttingDown),
                out = engine.prepare_candidate(
                    &request,
                    ContextStrategyKind::Background,
                    Some(request.binding.alias.as_str().to_owned()),
                    &cancel,
                ) => out,
            };
            engine.finish_background(conv, digest, res);
        });
    }
}
