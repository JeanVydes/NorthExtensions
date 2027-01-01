//! Supervised Shell job registry: owned jobs, hot-detach, and reconciled notifications.

mod control;
mod notify;
mod provider;
#[cfg(test)]
mod reaudit_tests;
mod render;
mod table;
mod terminal;
mod view;

use crate::config::ShellConfig;
use crate::contract::{DetachOutcome, JobId, JobView, ShellError};
use norte_core::{Cancellation, ToolContext, ToolOutput};
use norte_tools::{ShellHandle, ShellMode, ShellRequest, ShellStart, ShellTool};
use north_operation_api::jobs::JobLifecycle;
use north_tools::context_scope::ToolSessionScope;
pub(crate) use notify::NotificationHandle;
use notify::Subscriber;
use render::{bound_command, render_detached_view, render_with_job};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use table::{JobEntry, JobState, JobTable, TerminalSnapshot};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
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
    subscribers: Mutex<Vec<Subscriber>>,
    next_subscriber_id: AtomicU64,
    notify_pump: Notify,
    pump_started: AtomicBool,
    dropped_notifications: AtomicU64,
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
            next_subscriber_id: AtomicU64::new(1),
            notify_pump: Notify::new(),
            pump_started: AtomicBool::new(false),
            dropped_notifications: AtomicU64::new(0),
        }
    }

    /// Starts a shell job (foreground or background) under explicit ownership.
    #[allow(
        clippy::too_many_lines,
        reason = "keeps admission, handle start, registration, and detach handoff in one linear flow"
    )]
    pub(crate) async fn execute_shell(
        self: &Arc<Self>,
        context: &ToolContext,
        request: &ShellRequest,
    ) -> Result<ShellToolResult, ShellError> {
        if request.detach && !self.config.background_enabled {
            return Err(ShellError::BackgroundDisabled);
        }
        if request.mode == ShellMode::Pty && !self.config.limits.pty.enabled {
            return Err(ShellError::PtyDisabled);
        }
        let permit = Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| ShellError::Capacity)?;
        let process_token = self.shutdown.child_token();
        let process_cancel = Cancellation::from(process_token);
        // Hold a TaskTrackerToken from admission through worker registration so
        // shutdown cannot return while start() is still in flight.
        let start_token = {
            let guard = self.lock_table()?;
            if guard.shutting_down {
                return Err(ShellError::ShuttingDown);
            }
            self.tasks.token()
        };
        let call_id = context.call_id.map(|cid| cid.to_string());
        let command = bound_command(&request.script);
        let owner = ToolSessionScope::from_context(context);
        let lifecycle = if request.detach {
            JobLifecycle::Detached
        } else {
            JobLifecycle::Foreground
        };
        let handle = match self
            .tool
            .start(request, context, process_cancel.clone())
            .await
        {
            Ok(ShellStart::Started(handle)) => handle,
            Ok(ShellStart::Failed(output)) => {
                let job_id = JobId::generate();
                let shared = Arc::new(output);
                if let Ok(mut table) = self.lock_table() {
                    table.insert_failed(
                        job_id,
                        owner,
                        context.correlation,
                        call_id,
                        command,
                        lifecycle,
                        request.mode,
                        Arc::clone(&shared),
                        &self.config,
                    );
                }
                let rendered = render_with_job(job_id, &shared, None)?;
                drop(start_token);
                return Ok(ShellToolResult { output: rendered });
            }
            Err(_) => {
                drop(start_token);
                return Err(ShellError::Internal);
            }
        };
        let id = JobId::generate();
        let (done_tx, done_rx) = watch::channel(None);
        let (detach_tx, detach_rx) = watch::channel(request.detach);
        let reader = handle.snapshot_reader();
        let terminal = handle.terminal_reader();
        let control = handle.terminal_control();
        let pid = handle.pid();
        let attached = !request.detach;
        let (rejected, detached_view) = {
            let mut table = self.lock_table()?;
            if table.shutting_down {
                (Some(handle), None)
            } else {
                let entry = JobEntry {
                    id,
                    owner: owner.clone(),
                    correlation: context.correlation,
                    call_id,
                    command,
                    lifecycle,
                    done_tx,
                    state: JobState::Running {
                        attached,
                        detached_ever: request.detach,
                        cancelling: false,
                        mode: request.mode,
                        pid,
                        reader: Box::new(reader),
                        terminal,
                        control,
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
            drop(start_token);
            return Err(ShellError::ShuttingDown);
        }
        drop(start_token);
        if let Some(view) = detached_view {
            return Ok(ShellToolResult {
                output: render_detached_view(id, &view)?,
            });
        }
        self.await_attached(id, owner.as_ref(), context, done_rx, detach_rx)
            .await
    }

    async fn await_attached(
        &self,
        id: JobId,
        owner: Option<&ToolSessionScope>,
        context: &ToolContext,
        mut done_rx: watch::Receiver<Option<TerminalSnapshot>>,
        mut detach_rx: watch::Receiver<bool>,
    ) -> Result<ShellToolResult, ShellError> {
        let observer = done_rx.clone();
        let mut cancel_sent = false;
        loop {
            tokio::select! {
                biased;
                res = done_rx.wait_for(Option::is_some) => {
                    let snap = res
                        .map_err(|_| ShellError::Internal)?
                        .clone()
                        .ok_or(ShellError::Internal)?;
                    return Ok(ShellToolResult {
                        output: render_with_job(id, &snap.output, snap.pid)?,
                    });
                }
                res = detach_rx.wait_for(|detached| *detached) => {
                    let _ = res.map_err(|_| ShellError::Internal)?;
                    if let Some(snap) = observer.borrow().clone() {
                        return Ok(ShellToolResult {
                            output: render_with_job(id, &snap.output, snap.pid)?,
                        });
                    }
                    let view = self.snapshot_or_done(id, owner, &observer)?;
                    return Ok(ShellToolResult {
                        output: render_detached_view(id, &view)?,
                    });
                }
                () = context.detached(), if self.config.background_enabled => {
                    return self.finish_hot_detach(id, owner, &observer);
                }
                () = context.cancelled(), if !cancel_sent => {
                    cancel_sent = true;
                    if let Some(result) = self.cancel_if_attached(id, &observer)? {
                        return Ok(result);
                    }
                }
            }
        }
    }

    fn snapshot_or_done(
        &self,
        id: JobId,
        owner: Option<&ToolSessionScope>,
        done_rx: &watch::Receiver<Option<TerminalSnapshot>>,
    ) -> Result<JobView, ShellError> {
        if let Ok(view) = self.status(owner, None, id) {
            return Ok(view);
        }
        let snap = done_rx.borrow().clone().ok_or(ShellError::NotFound)?;
        Ok(view::from_terminal(id, &snap))
    }

    fn finish_hot_detach(
        &self,
        id: JobId,
        owner: Option<&ToolSessionScope>,
        done_rx: &watch::Receiver<Option<TerminalSnapshot>>,
    ) -> Result<ShellToolResult, ShellError> {
        match self.detach(owner, None, id) {
            Ok(DetachOutcome::Detached { job } | DetachOutcome::AlreadyDetached { job }) => {
                Ok(ShellToolResult {
                    output: render_detached_view(id, &job)?,
                })
            }
            Ok(DetachOutcome::AlreadyFinished { job }) => {
                let snap = done_rx.borrow().clone().ok_or(ShellError::Internal)?;
                Ok(ShellToolResult {
                    output: render_with_job(id, &snap.output, job.pid)?,
                })
            }
            Err(ShellError::NotFound) => {
                let snap = done_rx.borrow().clone().ok_or(ShellError::NotFound)?;
                Ok(ShellToolResult {
                    output: render_with_job(id, &snap.output, snap.pid)?,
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
            let output = Arc::new(handle.wait().await);
            registry.finish_and_notify(id, &output);
        });
    }

    fn lock_table(&self) -> Result<std::sync::MutexGuard<'_, JobTable>, ShellError> {
        self.table.lock().map_err(|_| ShellError::Internal)
    }
}
