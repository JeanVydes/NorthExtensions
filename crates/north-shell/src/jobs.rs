//! Supervised Shell job registry: every shell execution is always a job,
//! supports hot-detach without killing the process, survives turn exit when
//! detached, emits at most one notification on terminal transition, and drains
//! cleanly on extension shutdown.

mod control;
mod render;
mod table;

use crate::config::ShellConfig;
use crate::types::{DetachOutcome, JobId, ShellError};
use norte_core::{Cancellation, CorrelationId, Message, ToolContext, ToolOutput};
use norte_tools::{ShellHandle, ShellOutput, ShellRequest, ShellStart, ShellTool};
use north_tools::{DEFAULT_NOTIFICATION_CAPACITY, ToolNotification, ToolNotificationSource};
use render::{detached_shell_output, format_completion, render_detached_view, render_with_job};
use std::sync::{Arc, Mutex};
use table::{JobEntry, JobState, JobTable};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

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
    ///
    /// Every invocation creates a `JobId` and reserves capacity before spawn.
    /// Attached jobs can be hot-detached via `context.detached()` or
    /// [`Self::detach`] without interrupting the running process.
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
        let process_cancel = Cancellation::from(process_token.clone());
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
                let rendered = render_with_job(job_id, &output, None)?;
                return Ok(ShellToolResult { output: rendered });
            }
            Err(_) => return Err(ShellError::Internal),
        };
        let id = JobId::generate();
        let done = Arc::new(Notify::new());
        let detach_notify = Arc::new(Notify::new());
        let reader = handle.snapshot_reader();
        let pid = handle.pid();
        let attached = !request.detach;
        let rejected = {
            let mut table = self.lock_table()?;
            if table.shutting_down {
                Some(handle)
            } else {
                table.insert_running(JobEntry {
                    id,
                    correlation: context.correlation,
                    done: Arc::clone(&done),
                    state: JobState::Running {
                        attached,
                        detached_ever: request.detach,
                        pid,
                        reader: reader.clone(),
                        cancel: process_cancel,
                        detach_notify: Arc::clone(&detach_notify),
                    },
                });
                self.spawn_worker(id, handle, permit);
                None
            }
        };
        if let Some(handle) = rejected {
            handle.cancel();
            let _ = handle.wait().await;
            return Err(ShellError::ShuttingDown);
        }
        if request.detach {
            let output = detached_shell_output(id, &reader, pid)?;
            return Ok(ShellToolResult { output });
        }
        self.await_attached(id, context, &done, &detach_notify)
            .await
    }

    async fn await_attached(
        &self,
        id: JobId,
        context: &ToolContext,
        done: &Arc<Notify>,
        detach_notify: &Arc<Notify>,
    ) -> Result<ShellToolResult, ShellError> {
        loop {
            tokio::select! {
                biased;
                () = done.notified() => {
                    let view = self.status(id)?;
                    let output = view.output.ok_or(ShellError::Internal)?;
                    return Ok(ShellToolResult {
                        output: render_with_job(id, &output, view.pid)?,
                    });
                }
                () = detach_notify.notified() => {
                    let view = self.status(id)?;
                    return Ok(ShellToolResult {
                        output: render_detached_view(id, &view)?,
                    });
                }
                () = context.detached() => {
                    return self.finish_hot_detach(id);
                }
                () = context.cancelled() => {
                    // Check under the lock so a concurrent detach always wins
                    // over caller-turn cancellation and keeps the job alive.
                    let mut table = self.lock_table()?;
                    if let Some(entry) = table.entries.get_mut(&id) {
                        match &entry.state {
                            JobState::Running {
                                attached: true,
                                cancel,
                                ..
                            } => {
                                cancel.cancel();
                                drop(table);
                            }
                            JobState::Running { attached: false, .. } => {
                                let view = entry.view();
                                return Ok(ShellToolResult {
                                    output: render_detached_view(id, &view)?,
                                });
                            }
                            JobState::Finished { output, pid, .. } => {
                                return Ok(ShellToolResult {
                                    output: render_with_job(id, output, *pid)?,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish_hot_detach(&self, id: JobId) -> Result<ShellToolResult, ShellError> {
        match self.detach(id)? {
            DetachOutcome::Detached { job } | DetachOutcome::AlreadyDetached { job } => {
                Ok(ShellToolResult {
                    output: render_detached_view(id, &job)?,
                })
            }
            DetachOutcome::AlreadyFinished { job } => {
                let output = job.output.ok_or(ShellError::Internal)?;
                Ok(ShellToolResult {
                    output: render_with_job(id, &output, job.pid)?,
                })
            }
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
            subs.retain(|sender| sender.try_send(notification.clone()).is_ok());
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
            subs.push(tx);
        }
        rx
    }
}
