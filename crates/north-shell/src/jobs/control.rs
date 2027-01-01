//! Control actions (status, output, wait, hot-detach, cancel, list) and
//! orderly shutdown for [`super::JobRegistry`].

use super::JobRegistry;
use super::table::{JobEntry, JobState, TerminalSnapshot};
use crate::action::JobAction;
use crate::contract::JobResponse;
use crate::contract::{CancelOutcome, DetachOutcome, JobId, JobSummary, JobView, ShellError};
use norte_core::{Cancellation, CorrelationId};
use north_operation_api::jobs::JobLifecycle;
use north_tools::context_scope::ToolSessionScope;
use std::time::Duration;
use tokio::sync::watch;

pub(super) fn visible_to(
    scope: Option<&ToolSessionScope>,
    caller: Option<CorrelationId>,
    entry: &JobEntry,
) -> bool {
    let owner_ok = match scope {
        Some(expected) => entry.owner.as_ref() == Some(expected),
        None => entry.owner.is_none(),
    };
    owner_ok
        && match caller {
            None => true,
            Some(cid) => entry.correlation == Some(cid),
        }
}

impl JobRegistry {
    /// Executes one typed job-control action (shared by `manage_jobs` and RAEP).
    ///
    /// Cancelling `cancellation` aborts an in-flight `wait` without cancelling
    /// the observed job. When `scope` is `Some`, strictly enforces authenticated
    /// `(principal, session)` ownership; when `None`, matches only unscoped jobs.
    pub(crate) async fn handle_action(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        cancellation: &Cancellation,
        action: JobAction,
    ) -> Result<JobResponse, ShellError> {
        match action {
            JobAction::Status { job_id } | JobAction::Output { job_id } => {
                Ok(JobResponse::Job(self.status(scope, caller, job_id)?))
            }
            JobAction::Read {
                job_id,
                cursor,
                max_bytes,
                view,
            } => Ok(JobResponse::Projection {
                job_id,
                projection: self.read_projection(scope, caller, job_id, cursor, max_bytes, view)?,
            }),
            JobAction::WaitOutput {
                job_id,
                cursor,
                timeout_ms,
            } => {
                let bound = timeout_ms
                    .map_or(self.config.limits.default_timeout, Duration::from_millis)
                    .min(self.config.limits.max_timeout);
                let (ready, current) = self
                    .wait_output(scope, caller, cancellation, job_id, cursor, bound)
                    .await?;
                Ok(JobResponse::WaitOutput {
                    job_id,
                    ready,
                    cursor: current,
                })
            }
            JobAction::Write { job_id, payload } => {
                self.write_input(scope, caller, job_id, payload.into_bytes())?;
                Ok(JobResponse::Control { job_id })
            }
            JobAction::SendKey { job_id, key } => {
                self.send_key(scope, caller, job_id, key)?;
                Ok(JobResponse::Control { job_id })
            }
            JobAction::Interrupt { job_id } => {
                self.interrupt(scope, caller, job_id)?;
                Ok(JobResponse::Control { job_id })
            }
            JobAction::Resize { job_id, size } => {
                self.resize(scope, caller, job_id, size)?;
                Ok(JobResponse::Control { job_id })
            }
            JobAction::Wait { job_id, timeout_ms } => {
                let bound = timeout_ms
                    .map_or(self.config.limits.default_timeout, Duration::from_millis)
                    .min(self.config.limits.max_timeout);
                Ok(JobResponse::Job(
                    self.wait(scope, caller, cancellation, job_id, bound)
                        .await?,
                ))
            }
            JobAction::Detach { job_id } => {
                Ok(JobResponse::Detach(self.detach(scope, caller, job_id)?))
            }
            JobAction::Cancel { job_id } => {
                Ok(JobResponse::Cancel(self.cancel(scope, caller, job_id)?))
            }
            JobAction::List { limit } => Ok(JobResponse::List {
                jobs: self.list(scope, caller, limit.unwrap_or(64))?,
            }),
        }
    }

    /// Detaches an attached running job atomically without killing its process.
    pub(crate) fn detach(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
    ) -> Result<DetachOutcome, ShellError> {
        if !self.config.background_enabled {
            return Err(ShellError::BackgroundDisabled);
        }
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        let entry = table
            .entries
            .get_mut(&id)
            .filter(|e| visible_to(scope, caller, e))
            .ok_or(ShellError::NotFound)?;
        match &mut entry.state {
            JobState::Running {
                attached,
                detached_ever,
                detach_tx,
                ..
            } => {
                if *attached {
                    *attached = false;
                    *detached_ever = true;
                    entry.lifecycle = JobLifecycle::Detached;
                    let _ = detach_tx.send(true);
                    Ok(DetachOutcome::Detached { job: entry.view() })
                } else {
                    Ok(DetachOutcome::AlreadyDetached { job: entry.view() })
                }
            }
            JobState::Finished { .. } => Ok(DetachOutcome::AlreadyFinished { job: entry.view() }),
        }
    }

    /// Cancels an attached job atomically; falls back to `observer` if evicted after finish.
    pub(super) fn cancel_if_attached(
        &self,
        id: JobId,
        observer: &watch::Receiver<Option<TerminalSnapshot>>,
    ) -> Result<Option<super::ShellToolResult>, ShellError> {
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        let Some(entry) = table.entries.get_mut(&id) else {
            let snap = observer.borrow().clone().ok_or(ShellError::NotFound)?;
            return Ok(Some(super::ShellToolResult {
                output: super::render::render_with_job(id, &snap.output, snap.pid)?,
            }));
        };
        match &mut entry.state {
            JobState::Running {
                attached: true,
                cancelling,
                cancel,
                ..
            } => {
                *cancelling = true;
                cancel.cancel();
                Ok(None)
            }
            JobState::Running {
                attached: false, ..
            } => Ok(Some(super::ShellToolResult {
                output: super::render::render_detached_view(id, &entry.view())?,
            })),
            JobState::Finished { output, pid, .. } => Ok(Some(super::ShellToolResult {
                output: super::render::render_with_job(id, output, *pid)?,
            })),
        }
    }

    /// Signals idempotent cancellation of a job's own process token.
    pub(crate) fn cancel(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
    ) -> Result<CancelOutcome, ShellError> {
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        let entry = table
            .entries
            .get_mut(&id)
            .filter(|e| visible_to(scope, caller, e))
            .ok_or(ShellError::NotFound)?;
        match &mut entry.state {
            JobState::Running {
                cancelling, cancel, ..
            } => {
                *cancelling = true;
                cancel.cancel();
                Ok(CancelOutcome::Signalled { job_id: id })
            }
            JobState::Finished { .. } => Ok(CancelOutcome::AlreadyFinished { job_id: id }),
        }
    }

    /// Returns the live or retained view for one job.
    pub(crate) fn status(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
    ) -> Result<JobView, ShellError> {
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        table
            .entries
            .get(&id)
            .filter(|e| visible_to(scope, caller, e))
            .map(JobEntry::view)
            .ok_or(ShellError::NotFound)
    }

    /// Lists lightweight metadata for active and retained jobs newest-first.
    pub(crate) fn list(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        limit: usize,
    ) -> Result<Vec<JobSummary>, ShellError> {
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        let cap = limit.clamp(
            1,
            self.config
                .max_retained_results
                .saturating_add(self.config.max_concurrent_processes),
        );
        Ok(table
            .order
            .iter()
            .filter_map(|id| table.entries.get(id))
            .filter(|entry| visible_to(scope, caller, entry))
            .take(cap)
            .map(JobEntry::summary)
            .collect())
    }

    /// Waits up to `timeout` for a job to finish without detaching or cancelling it.
    pub(crate) async fn wait(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        cancellation: &Cancellation,
        id: JobId,
        timeout: Duration,
    ) -> Result<JobView, ShellError> {
        let mut done_rx = {
            let mut table = self.lock_table()?;
            table.evict(&self.config);
            let entry = table
                .entries
                .get(&id)
                .filter(|e| visible_to(scope, caller, e))
                .ok_or(ShellError::NotFound)?;
            match &entry.state {
                JobState::Finished { .. } => return Ok(entry.view()),
                JobState::Running { .. } => entry.done_tx.subscribe(),
            }
        };
        let snap = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(ShellError::Cancelled),
            res = tokio::time::timeout(timeout, done_rx.wait_for(Option::is_some)) => {
                res.map_err(|_| ShellError::TimedOut)?
                    .map_err(|_| ShellError::Internal)?
                    .clone()
                    .ok_or(ShellError::Internal)?
            }
        };
        Ok(super::view::from_terminal(id, &snap))
    }

    /// Stops accepting new jobs, cancels all running jobs, drops subscribers, and awaits full drain.
    pub(crate) async fn shutdown(&self) {
        if let Ok(mut table) = self.table.lock() {
            table.shutting_down = true;
        }
        self.shutdown.cancel();
        self.tasks.close();
        self.tasks.wait().await;
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.clear();
        }
    }
}
