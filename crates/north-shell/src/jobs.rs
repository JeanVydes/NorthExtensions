//! Supervised Shell job registry: owned jobs, hot-detach, single notification.

mod control;
mod render;
mod table;

use crate::config::ShellConfig;
use crate::types::{DetachOutcome, JobId, JobView, ShellError};
use norte_core::{Cancellation, CorrelationId, Message, ToolContext, ToolOutput};
use norte_tools::{ShellHandle, ShellOutput, ShellRequest, ShellStart, ShellTool};
use north_tools::{DEFAULT_NOTIFICATION_CAPACITY, ToolNotification, ToolNotificationSource};
use render::{format_completion, render_detached_view, render_with_job};
use std::sync::{Arc, Mutex};
use table::{JobEntry, JobState, JobTable};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

const MAX_SUBSCRIBERS: usize = 16;

/// Outcome returned from [`JobRegistry::execute_shell`].
pub(crate) struct ShellToolResult {
    pub(crate) output: ToolOutput,
}

/// Shared registry owning all active and retained Shell jobs.
pub(crate) struct JobRegistry {
    tool: ShellTool,
    config: ShellConfig,
    permits: Arc<Semaphore>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
    table: Mutex<JobTable>,
    subscribers: Mutex<Vec<mpsc::Sender<ToolNotification>>>,
}

impl JobRegistry {
    /// Builds a registry over one configured [`ShellTool`].
    pub(crate) fn new(tool: ShellTool, config: ShellConfig) -> Self {
        Self {
            tool,
            permits: Arc::new(Semaphore::new(config.max_concurrent_processes)),
            config,
            shutdown: CancellationToken::new(),
            tasks: TaskTracker::new(),
            table: Mutex::new(JobTable::new()),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    /// Starts a shell job (foreground or background) under explicit ownership.
    pub(crate) async fn execute_shell(
        self: &Arc<Self>,
        context: &ToolContext,
        request: &ShellRequest,
    ) -> Result<ShellToolResult, ShellError> {
        if request.detach && !self.config.background_enabled {
            return Err(ShellError::BackgroundDisabled);
        }
        let permit = Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| ShellError::Capacity)?;
        let process_token = self.shutdown.child_token();
        let process_cancel = Cancellation::from(process_token);
        {
            let guard = self.lock_table()?;
            if guard.shutting_down {
                return Err(ShellError::ShuttingDown);
            }
        }
        let handle = match self
            .tool
            .start(request, context, process_cancel.clone())
            .await
        {
            Ok(ShellStart::Started(handle)) => handle,
            Ok(ShellStart::Failed(output)) => {
                let job_id = JobId::generate();
                if let Ok(mut table) = self.lock_table() {
                    table.insert_failed(job_id, context.correlation, output.clone(), &self.config);
                }
                return Ok(ShellToolResult {
                    output: render_with_job(job_id, &output, None)?,
                });
            }
            Err(_) => return Err(ShellError::Internal),
        };
        let id = JobId::generate();
        let (done_tx, done_rx) = watch::channel(None);
        let (detach_tx, detach_rx) = watch::channel(request.detach);
        let reader = handle.snapshot_reader();
        let pid = handle.pid();
        let attached = !request.detach;
        let (rejected, detached_view) = {
            let mut table = self.lock_table()?;
            if table.shutting_down {
                (Some(handle), None)
            } else {
                let entry = JobEntry {
                    id,
                    correlation: context.correlation,
                    done_tx,
                    state: JobState::Running {
                        attached,
                        detached_ever: request.detach,
                        pid,
                        reader,
                        cancel: process_cancel,
                        detach_tx,
                    },
                };
                let view = request.detach.then(|| entry.view());
                table.insert_running(entry);
                self.spawn_worker(id, handle, permit);
                (None, view)
            }
        };
        if let Some(handle) = rejected {
            handle.cancel();
            let _ = handle.wait().await;
            return Err(ShellError::ShuttingDown);
        }
        if let Some(view) = detached_view {
            return Ok(ShellToolResult {
                output: render_detached_view(id, &view)?,
            });
        }
        self.await_attached(id, pid, context, done_rx, detach_rx)
            .await
    }

    async fn await_attached(
        &self,
        id: JobId,
        pid: Option<u32>,
        context: &ToolContext,
        mut done_rx: watch::Receiver<Option<ShellOutput>>,
        mut detach_rx: watch::Receiver<bool>,
    ) -> Result<ShellToolResult, ShellError> {
        let observer = done_rx.clone();
        let mut cancel_sent = false;
        loop {
            tokio::select! {
                biased;
                res = done_rx.wait_for(Option::is_some) => {
                    let output = res
                        .map_err(|_| ShellError::Internal)?
                        .clone()
                        .ok_or(ShellError::Internal)?;
                    return Ok(ShellToolResult {
                        output: render_with_job(id, &output, pid)?,
                    });
                }
                res = detach_rx.wait_for(|detached| *detached) => {
                    let _ = res.map_err(|_| ShellError::Internal)?;
                    let view = self.snapshot_or_done(id, pid, &observer)?;
                    return Ok(ShellToolResult {
                        output: render_detached_view(id, &view)?,
                    });
                }
                () = context.detached(), if self.config.background_enabled => {
                    return self.finish_hot_detach(id, pid, &observer);
                }
                () = context.cancelled(), if !cancel_sent => {
                    cancel_sent = true;
                    if let Some(result) = self.cancel_if_attached(id)? {
                        return Ok(result);
                    }
                }
            }
        }
    }

    fn cancel_if_attached(&self, id: JobId) -> Result<Option<ShellToolResult>, ShellError> {
        // Check under the lock so a concurrent detach always wins
        // over caller-turn cancellation and keeps the job alive.
        let table = self.lock_table()?;
        let entry = table.entries.get(&id).ok_or(ShellError::NotFound)?;
        match &entry.state {
            JobState::Running {
                attached: true,
                cancel,
                ..
            } => {
                cancel.cancel();
                Ok(None)
            }
            JobState::Running {
                attached: false, ..
            } => {
                let view = entry.view();
                Ok(Some(ShellToolResult {
                    output: render_detached_view(id, &view)?,
                }))
            }
            JobState::Finished { output, pid, .. } => Ok(Some(ShellToolResult {
                output: render_with_job(id, output, *pid)?,
            })),
        }
    }

    fn snapshot_or_done(
        &self,
        id: JobId,
        pid: Option<u32>,
        done_rx: &watch::Receiver<Option<ShellOutput>>,
    ) -> Result<JobView, ShellError> {
        if let Ok(view) = self.status(None, id) {
            return Ok(view);
        }
        let output = done_rx.borrow().clone().ok_or(ShellError::NotFound)?;
        Ok(JobView::finished(id, true, pid, &output))
    }

    fn finish_hot_detach(
        &self,
        id: JobId,
        pid: Option<u32>,
        done_rx: &watch::Receiver<Option<ShellOutput>>,
    ) -> Result<ShellToolResult, ShellError> {
        match self.detach(None, id) {
            Ok(DetachOutcome::Detached { job } | DetachOutcome::AlreadyDetached { job }) => {
                Ok(ShellToolResult {
                    output: render_detached_view(id, &job)?,
                })
            }
            Ok(DetachOutcome::AlreadyFinished { job }) => {
                let output = done_rx.borrow().clone().ok_or(ShellError::Internal)?;
                Ok(ShellToolResult {
                    output: render_with_job(id, &output, job.pid)?,
                })
            }
            Err(ShellError::NotFound) => {
                let output = done_rx.borrow().clone().ok_or(ShellError::NotFound)?;
                Ok(ShellToolResult {
                    output: render_with_job(id, &output, pid)?,
                })
            }
            Err(err) => Err(err),
        }
    }

    fn spawn_worker(
        self: &Arc<Self>,
        id: JobId,
        handle: ShellHandle,
        permit: OwnedSemaphorePermit,
    ) {
        let registry = Arc::clone(self);
        self.tasks.spawn(async move {
            let _permit = permit;
            let output = handle.wait().await;
            let (should_notify, correlation) = {
                match registry.lock_table() {
                    Ok(mut table) => table.mark_finished(id, output.clone(), &registry.config),
                    Err(_) => (false, None),
                }
            };
            if should_notify && let Some(correlation) = correlation {
                registry.emit_completion(id, correlation, &output);
            }
        });
    }

    fn emit_completion(&self, id: JobId, correlation: CorrelationId, output: &ShellOutput) {
        let text = format_completion(id, output);
        let notification = ToolNotification {
            id: id.as_uuid(),
            correlation,
            message: Message::user(text),
        };
        if let Ok(mut subs) = self.subscribers.lock() {
            // Keep subscribers on transient Full backpressure; only drop closed receivers.
            subs.retain(|sender| {
                !matches!(
                    sender.try_send(notification.clone()),
                    Err(mpsc::error::TrySendError::Closed(_))
                )
            });
        }
    }

    fn lock_table(&self) -> Result<std::sync::MutexGuard<'_, JobTable>, ShellError> {
        self.table.lock().map_err(|_| ShellError::Internal)
    }
}

impl ToolNotificationSource for JobRegistry {
    fn subscribe(&self) -> mpsc::Receiver<ToolNotification> {
        let (tx, rx) = mpsc::channel(DEFAULT_NOTIFICATION_CAPACITY);
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|sender| !sender.is_closed());
            if subs.len() < MAX_SUBSCRIBERS {
                subs.push(tx);
            }
        }
        rx
    }
}
