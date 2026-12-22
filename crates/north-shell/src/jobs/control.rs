//! Control actions (status, output, wait, hot-detach, cancel, list) and
//! orderly shutdown for [`super::JobRegistry`].

use super::JobRegistry;
use super::table::{JobEntry, JobState};
use crate::types::{
    CancelOutcome, DetachOutcome, JobAction, JobId, JobPhase, JobResponse, JobView, ShellError,
};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

impl JobRegistry {
    /// Executes one typed job-control action (shared by `manage_jobs` and RAEP).
    pub(crate) async fn handle_action(&self, action: JobAction) -> Result<JobResponse, ShellError> {
        match action {
            JobAction::Status { job_id } | JobAction::Output { job_id } => {
                Ok(JobResponse::Job(self.status(JobId::from_str(&job_id)?)?))
            }
            JobAction::Wait { job_id, timeout_ms } => {
                let id = JobId::from_str(&job_id)?;
                let bound = timeout_ms
                    .map_or(self.config.limits.default_timeout, Duration::from_millis)
                    .min(self.config.limits.max_timeout);
                Ok(JobResponse::Job(self.wait(id, bound).await?))
            }
            JobAction::Detach { job_id } => {
                Ok(JobResponse::Detach(self.detach(JobId::from_str(&job_id)?)?))
            }
            JobAction::Cancel { job_id } => {
                Ok(JobResponse::Cancel(self.cancel(JobId::from_str(&job_id)?)?))
            }
            JobAction::List { limit } => Ok(JobResponse::List {
                jobs: self.list(limit.unwrap_or(64))?,
            }),
        }
    }

    /// Detaches an attached running job atomically without killing its process.
    pub(crate) fn detach(&self, id: JobId) -> Result<DetachOutcome, ShellError> {
        if !self.config.background_enabled {
            return Err(ShellError::BackgroundDisabled);
        }
        let mut table = self.lock_table()?;
        let entry = table.entries.get_mut(&id).ok_or(ShellError::NotFound)?;
        match &mut entry.state {
            JobState::Running {
                attached,
                detached_ever,
                detach_notify,
                ..
            } => {
                if *attached {
                    *attached = false;
                    *detached_ever = true;
                    let notify = Arc::clone(detach_notify);
                    let job = entry.view();
                    notify.notify_waiters();
                    Ok(DetachOutcome::Detached { job })
                } else {
                    Ok(DetachOutcome::AlreadyDetached { job: entry.view() })
                }
            }
            JobState::Finished { .. } => Ok(DetachOutcome::AlreadyFinished { job: entry.view() }),
        }
    }

    /// Signals idempotent cancellation of a job's own process token.
    pub(crate) fn cancel(&self, id: JobId) -> Result<CancelOutcome, ShellError> {
        let table = self.lock_table()?;
        let entry = table.entries.get(&id).ok_or(ShellError::NotFound)?;
        match &entry.state {
            JobState::Running { cancel, .. } => {
                cancel.cancel();
                Ok(CancelOutcome::Signalled {
                    job_id: id.to_string(),
                })
            }
            JobState::Finished { .. } => Ok(CancelOutcome::AlreadyFinished {
                job_id: id.to_string(),
            }),
        }
    }

    /// Returns the live or retained view for one job.
    pub(crate) fn status(&self, id: JobId) -> Result<JobView, ShellError> {
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        table
            .entries
            .get(&id)
            .map(JobEntry::view)
            .ok_or(ShellError::NotFound)
    }

    /// Lists active and retained jobs newest-first up to `limit`.
    pub(crate) fn list(&self, limit: usize) -> Result<Vec<JobView>, ShellError> {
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
            .take(cap)
            .filter_map(|id| table.entries.get(id).map(JobEntry::view))
            .collect())
    }

    /// Waits up to `timeout` for a job to finish without detaching or cancelling it.
    pub(crate) async fn wait(&self, id: JobId, timeout: Duration) -> Result<JobView, ShellError> {
        let done = {
            let table = self.lock_table()?;
            let entry = table.entries.get(&id).ok_or(ShellError::NotFound)?;
            if matches!(entry.state, JobState::Finished { .. }) {
                return Ok(entry.view());
            }
            Arc::clone(&entry.done)
        };
        let notified = done.notified();
        if let Ok(view) = self.status(id)
            && matches!(view.phase, JobPhase::Finished)
        {
            return Ok(view);
        }
        tokio::time::timeout(timeout, notified)
            .await
            .map_err(|_| ShellError::TimedOut)?;
        self.status(id)
    }

    /// Stops accepting new jobs, cancels all running jobs, and awaits full drain.
    pub(crate) async fn shutdown(&self) {
        if let Ok(mut table) = self.table.lock() {
            table.shutting_down = true;
            self.shutdown.cancel();
            self.tasks.close();
        } else {
            self.shutdown.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }
}
