//! The loop service: injected capabilities, bounded admission and shutdown.

use crate::execution;
use crate::limits::LoopLimits;
use crate::{AgentLoop, LoopError, RunOutcome, RunRequest};
use north_agents::AgentRegistry;
use north_conversations::{ConversationStore, ConversationWriter};
use north_extension_api::ProvidedServiceRef;
use north_inference_api::{InferenceService, ModelCatalog};
use north_tools::ToolProviderContract;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Singletons injected once at initialization.
pub(crate) struct Services {
    pub(crate) agents: Arc<dyn AgentRegistry>,
    pub(crate) conversations: Arc<dyn ConversationStore<Writer = ConversationWriter>>,
    pub(crate) models: Arc<dyn ModelCatalog>,
    pub(crate) inference: Arc<dyn InferenceService>,
    pub(crate) providers: Vec<ProvidedServiceRef<ToolProviderContract>>,
}

/// One installed agent loop.
///
/// The handle is a shared reference to one owned loop instance. Each run is a
/// tracked Tokio task holding its own admission permit, so dropping the
/// caller's future abandons the result but never the admitted work.
pub(crate) struct LoopService {
    inner: Arc<Inner>,
}

/// Shared state of one loop instance.
pub(crate) struct Inner {
    pub(crate) services: Services,
    pub(crate) limits: LoopLimits,
    permits: Arc<Semaphore>,
    shutdown: CancellationToken,
}

impl std::ops::Deref for LoopService {
    type Target = Inner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// Aborts its task when dropped, so no watcher outlives its run.
struct Watched(JoinHandle<()>);

impl Drop for Watched {
    fn drop(&mut self) {
        self.0.abort();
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
        if self.cancellation.is_cancelled() {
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
        cancellation: CancellationToken,
    ) -> Result<RunOutcome, LoopError> {
        request.validate()?;
        let permit = Arc::new(
            Arc::clone(&self.permits)
                .try_acquire_owned()
                .map_err(|_| LoopError::Capacity)?,
        );
        let context = self.admit(&cancellation)?;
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
        self.shutdown.cancel();
        let total = u32::try_from(self.limits.max_concurrent_runs.get()).unwrap_or(u32::MAX);
        if let Ok(drained) = Arc::clone(&self.permits).acquire_many_owned(total).await {
            drop(drained);
        }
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
            tokio::spawn(async move {
                tokio::select! {
                    () = caller.cancelled() => token.cancel(),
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
        let inner = Arc::clone(&self.inner);
        // The task owns the run: dropping this future detaches the result but
        // keeps the admission permit, writer and cancellation under ownership
        // until physical settlement. Shutdown drains through the same permits.
        tokio::spawn(async move { LoopService { inner }.execute(request, cancellation).await })
            .await
            .map_err(|_| LoopError::OutcomeUnknown)?
    }
}
