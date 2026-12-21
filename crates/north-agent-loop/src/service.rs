//! The loop service: injected capabilities, bounded admission and shutdown.

use crate::execution;
use crate::limits::LoopLimits;
use crate::{AgentLoop, LoopError, RunOutcome, RunRequest};
use north_agents::AgentRegistry;
use north_conversations::{ConversationStore, ConversationWriter};
use north_extension_api::ProvidedServiceRef;
use north_inference_api::{InferenceService, ModelCatalog};
use north_tools::ToolProviderContract;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Singletons injected once at initialization.
pub(crate) struct Services {
    /// Agent registry.
    pub(crate) agents: Arc<dyn AgentRegistry>,
    /// Conversation persistence.
    pub(crate) conversations: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    /// Model catalog.
    pub(crate) models: Arc<dyn ModelCatalog>,
    /// Supervised inference.
    pub(crate) inference: Arc<dyn InferenceService>,
    /// Authorized tool providers.
    pub(crate) providers: Vec<ProvidedServiceRef<ToolProviderContract>>,
}

/// One installed agent loop.
///
/// The handle is a shared reference to one owned loop instance. Each run is a
/// tracked Tokio task holding its own admission permit, so dropping the
/// caller's future abandons the result but never the admitted work.
pub(crate) struct LoopService {
    pub(crate) inner: Arc<Inner>,
}

/// Shared state of one loop instance.
#[doc(hidden)]
pub(crate) struct Inner {
    pub(crate) services: Services,
    pub(crate) limits: LoopLimits,
    permits: Arc<Semaphore>,
    shutdown: CancellationToken,
    admission: Mutex<()>,
    tasks: TaskTracker,
}

/// Aborts its task when dropped, so no watcher outlives its run.
struct Watched(JoinHandle<()>);

impl Drop for Watched {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Signals cancellation when the caller drops its result future.
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Per-run view shared with the execution algorithm.
pub(crate) struct RunContext {
    pub(crate) cancellation: CancellationToken,
    pub(crate) deadline: Instant,
    pub(crate) shutdown: CancellationToken,
    _watcher: Watched,
}

impl Drop for RunContext {
    fn drop(&mut self) {
        // Dropping the caller future must not leave admitted work without a
        // cancellation signal.
        self.cancellation.cancel();
    }
}

impl RunContext {
    /// Classifies why the run token fired.
    pub(crate) fn stopped(&self) -> LoopError {
        if self.shutdown.is_cancelled() {
            LoopError::ShuttingDown
        } else if Instant::now() >= self.deadline {
            LoopError::DeadlineExceeded
        } else {
            LoopError::Cancelled
        }
    }

    /// Fails when the run must stop now.
    pub(crate) fn check(&self) -> Result<(), LoopError> {
        if self.cancellation.is_cancelled() || Instant::now() >= self.deadline {
            Err(self.stopped())
        } else {
            Ok(())
        }
    }

    /// Time left before the absolute deadline.
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

impl LoopService {
    /// Builds the service from injected capabilities.
    pub(crate) fn new(services: Services, limits: LoopLimits) -> Self {
        Self {
            inner: Arc::new(Inner {
                services,
                permits: Arc::new(Semaphore::new(limits.max_concurrent_runs.get())),
                shutdown: CancellationToken::new(),
                admission: Mutex::new(()),
                tasks: TaskTracker::new(),
                limits,
            }),
        }
    }

    /// Rejects new runs and waits for admitted ones to settle.
    pub(crate) async fn shutdown(&self) {
        self.inner.shutdown().await;
    }

    /// Runs one admitted execution in this owned task.
    async fn execute(
        &self,
        request: RunRequest,
        context: RunContext,
        permit: Arc<tokio::sync::OwnedSemaphorePermit>,
    ) -> Result<RunOutcome, LoopError> {
        let outcome = execution::run(self, &request, &context, &permit).await;
        let outcome = match outcome {
            Err(LoopError::Cancelled) => Err(context.stopped()),
            other => other,
        };
        drop(context);
        drop(permit);
        outcome
    }
}

impl Inner {
    /// Rejects new runs and waits for admitted ones to settle.
    async fn shutdown(&self) {
        {
            let _admission = self
                .admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.shutdown.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }

    fn admit(&self, cancellation: &CancellationToken) -> Result<RunContext, LoopError> {
        if self.shutdown.is_cancelled() {
            return Err(LoopError::ShuttingDown);
        }
        if cancellation.is_cancelled() {
            return Err(LoopError::Cancelled);
        }
        let deadline = Instant::now()
            .checked_add(self.limits.timeout)
            .ok_or(LoopError::InvalidInput)?;
        let token = self.shutdown.child_token();
        let watcher = {
            let token = token.clone();
            let caller = cancellation.clone();
            let shutdown = self.shutdown.clone();
            self.tasks.spawn(async move {
                tokio::select! {
                    () = caller.cancelled() => token.cancel(),
                    () = shutdown.cancelled() => token.cancel(),
                    () = tokio::time::sleep_until(deadline.into()) => token.cancel(),
                }
            })
        };
        Ok(RunContext {
            cancellation: token,
            deadline,
            shutdown: self.shutdown.clone(),
            _watcher: Watched(watcher),
        })
    }
}

#[async_trait::async_trait]
impl AgentLoop for LoopService {
    async fn run(
        &self,
        request: RunRequest,
        cancellation: CancellationToken,
    ) -> Result<RunOutcome, LoopError> {
        request.validate()?;
        let caller = cancellation.child_token();
        let _guard = CancelOnDrop(caller.clone());
        let task = {
            let _admission = self
                .inner
                .admission
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            let context = self.inner.admit(&caller)?;
            let permit = Arc::new(
                Arc::clone(&self.inner.permits)
                    .try_acquire_owned()
                    .map_err(|_| LoopError::Capacity)?,
            );
            let inner = Arc::clone(&self.inner);
            self.inner.tasks.spawn(async move {
                LoopService { inner }
                    .execute(request, context, permit)
                    .await
            })
        };
        task.await.map_err(|_| LoopError::OutcomeUnknown)?
    }
}
