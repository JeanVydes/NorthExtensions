//! The loop service: injected capabilities, owned task supervision, and
//! coordinator wiring.

mod api;
mod historical;

use crate::LoopError;
use crate::coordinator::{Coordinator, Dispatch, InputFingerprint};
use crate::execution;
use crate::identity::{InputId, LoopExecutionId};
use crate::limits::{AuthorityPolicy, LoopLimits};
use crate::outcome::ExecutionPhase;
use crate::request::{DeliveryPolicy, RemovePendingOutcome, WakePolicy};
use crate::ring::ExecutionRecord;
use norte_core::Message;
use north_agents::{AgentId, AgentRegistry};
use north_conversations::{
    ConversationId, ConversationStore, ConversationWriter, ItemId, MessageProvenance, OperationId,
};
use north_extension_api::ProvidedServiceRef;
use north_inference_api::{InferenceService, ModelCatalog};
use north_tools::{ToolNotificationSource, ToolProviderContract};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Singletons injected once at initialization.
pub(crate) struct Services {
    pub(crate) agents: Arc<dyn AgentRegistry>,
    pub(crate) conversations: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    pub(crate) models: Arc<dyn ModelCatalog>,
    pub(crate) inference: Arc<dyn InferenceService>,
    pub(crate) providers: Vec<ProvidedServiceRef<ToolProviderContract>>,
}

/// One installed Agent Loop instance.
pub(crate) struct LoopService {
    pub(crate) inner: Arc<Inner>,
}

/// Shared state of one loop instance.
pub(crate) struct Inner {
    pub(crate) services: Services,
    pub(crate) limits: LoopLimits,
    pub(crate) authority: AuthorityPolicy,
    permits: Arc<Semaphore>,
    lookups: Arc<Semaphore>,
    pub(crate) shutdown: CancellationToken,
    pub(crate) coordinator: Mutex<Coordinator>,
    correlations: Mutex<crate::notifications::CorrelationMap>,
    notification_sources: OnceLock<Vec<Arc<dyn ToolNotificationSource>>>,
    pub(crate) dropped_notifications: AtomicU64,
    tasks: TaskTracker,
}

/// Aborts its deadline watcher task when dropped.
struct Watched(JoinHandle<()>);

impl Drop for Watched {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Per-execution control context.
///
/// Separates ordinary execution cancellation (`cancellation`) from bounded
/// settlement authority (`shutdown` + `settlement_timeout`).
pub(crate) struct RunContext {
    pub(crate) execution: LoopExecutionId,
    pub(crate) cancellation: CancellationToken,
    pub(crate) deadline: Instant,
    pub(crate) shutdown: CancellationToken,
    pub(crate) record: Arc<ExecutionRecord>,
    _watcher: Watched,
}

impl RunContext {
    /// Classifies why ordinary execution stopped.
    pub(crate) fn stopped(&self) -> LoopError {
        if self.shutdown.is_cancelled() {
            LoopError::ShuttingDown
        } else if Instant::now() >= self.deadline {
            LoopError::DeadlineExceeded
        } else {
            LoopError::Cancelled
        }
    }

    /// Returns `Err` when ordinary execution must stop now.
    pub(crate) fn check(&self) -> Result<(), LoopError> {
        if self.cancellation.is_cancelled() || Instant::now() >= self.deadline {
            Err(self.stopped())
        } else {
            Ok(())
        }
    }

    /// Time left before the absolute run deadline.
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

impl LoopService {
    /// Builds the service from injected capabilities.
    pub(crate) fn new(services: Services, limits: LoopLimits, authority: AuthorityPolicy) -> Self {
        Self {
            inner: Arc::new(Inner {
                services,
                lookups: Arc::new(Semaphore::new(limits.max_total_pending.get())),
                permits: Arc::new(Semaphore::new(limits.max_concurrent_runs.get())),
                shutdown: CancellationToken::new(),
                coordinator: Mutex::new(Coordinator::new()),
                correlations: Mutex::new(crate::notifications::CorrelationMap::new()),
                notification_sources: OnceLock::new(),
                dropped_notifications: AtomicU64::new(0),
                tasks: TaskTracker::new(),
                limits,
                authority,
            }),
        }
    }

    /// Rejects new work, cancels active executions, and awaits bounded
    /// settlement and task drain.
    pub(crate) async fn shutdown(&self) {
        self.inner.shutdown().await;
    }

    /// Starts supervised notification intake tasks for authenticated tool
    /// notification providers.
    pub(crate) fn start_notifications(
        &self,
        sources: Vec<ProvidedServiceRef<north_tools::ToolNotificationContract>>,
    ) {
        crate::notifications::start(&self.inner, sources);
    }
}

impl Inner {
    pub(crate) fn register_notification_sources(
        &self,
        sources: Vec<Arc<dyn ToolNotificationSource>>,
    ) {
        let _ = self.notification_sources.set(sources);
    }

    pub(crate) fn correlation_for(
        &self,
        conversation: ConversationId,
        agent: AgentId,
    ) -> Result<norte_core::CorrelationId, LoopError> {
        let sources = self.notification_sources.get().map(Vec::as_slice);
        self.correlations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .correlation_for(conversation, agent, |cid| {
                sources.is_some_and(|list| list.iter().any(|src| src.is_correlation_active(cid)))
            })
            .ok_or(LoopError::Capacity)
    }

    pub(crate) fn lookup_correlation(
        &self,
        correlation: norte_core::CorrelationId,
    ) -> Option<crate::notifications::CorrelationTarget> {
        self.correlations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .target_for(correlation)
    }

    pub(crate) fn spawn_notification_task(
        &self,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let mut guard = self
            .coordinator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.shutdown.is_cancelled() {
            return;
        }
        self.tasks.spawn(future);
        let _ = &mut *guard;
    }

    /// Shuts down the loop cleanly and awaits all owned tasks.
    pub(crate) async fn shutdown(&self) {
        {
            let mut coord = self
                .coordinator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            coord.begin_shutdown();
            self.shutdown.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }

    pub(crate) fn remove_pending_owned(
        &self,
        conversation: ConversationId,
        input: InputId,
        owner: &MessageProvenance,
    ) -> Result<RemovePendingOutcome, LoopError> {
        let mut coord = self
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        Ok(coord.remove_pending(conversation, input, owner))
    }

    pub(crate) fn spawn_dispatch(self: &Arc<Self>, dispatch: Dispatch) {
        let inner = Arc::clone(self);
        self.tasks.spawn(async move {
            inner.drive_dispatch(dispatch).await;
        });
    }

    async fn drive_dispatch(self: &Arc<Self>, mut dispatch: Dispatch) {
        loop {
            let conversation = dispatch.input.conversation;
            let exec_id = dispatch.id;
            let permit = dispatch.permit;
            let context = match self.build_context(exec_id, dispatch.cancel, dispatch.record) {
                Ok(ctx) => ctx,
                Err(error) => {
                    let next = {
                        let mut coord = self
                            .coordinator
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        coord.finalize_and_handoff(
                            conversation,
                            exec_id,
                            Err(error),
                            permit,
                            &self.shutdown,
                            &self.limits,
                        )
                    };
                    match next {
                        Some(next_dispatch) => {
                            dispatch = next_dispatch;
                            continue;
                        }
                        None => return,
                    }
                }
            };
            context.record.set_phase(ExecutionPhase::Admitted);
            let service = LoopService {
                inner: Arc::clone(self),
            };
            let next = execution::run_owned(&service, dispatch.input, &context, permit).await;
            drop(context);
            match next {
                Some(next_dispatch) => dispatch = next_dispatch,
                None => return,
            }
        }
    }

    fn build_context(
        &self,
        execution: LoopExecutionId,
        cancellation: CancellationToken,
        record: Arc<ExecutionRecord>,
    ) -> Result<RunContext, LoopError> {
        let deadline = Instant::now()
            .checked_add(self.limits.timeout)
            .ok_or(LoopError::InvalidInput)?;
        let token = cancellation.clone();
        let watcher = self.tasks.spawn(async move {
            tokio::select! {
                () = token.cancelled() => {}
                () = tokio::time::sleep_until(deadline.into()) => token.cancel(),
            }
        });
        Ok(RunContext {
            execution,
            cancellation,
            deadline,
            shutdown: self.shutdown.clone(),
            record,
            _watcher: Watched(watcher),
        })
    }
}
