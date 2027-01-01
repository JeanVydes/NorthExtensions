//! `JobsProvider` implementation exposing [`super::JobRegistry`] through the
//! canonical `north.jobs.query@0.1.0` and `north.jobs.control@0.1.0` contracts.

#[path = "provider_map.rs"]
mod map;
#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;

use super::JobRegistry;
use super::control::visible_to;
use super::table::JobState;
use crate::contract::CancelOutcome;
use async_trait::async_trait;
use map::{
    combined_text, map_error, scope_key, slice_utf8, summary_from_terminal, summary_of, to_api_id,
    to_shell_id,
};
use norte_tools::{ShellProjection, TerminalView};
use north_operation_api::jobs::{
    JobCancelOutcome, JobDetachOutcome, JobId, JobLifecycle, JobOutputChunk, JobScope, JobSummary,
    JobsError, JobsProvider, OutputStream,
};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const DEFAULT_OUTPUT_CHUNK_BYTES: usize = 32 * 1024;

#[async_trait]
impl JobsProvider for JobRegistry {
    async fn list(
        &self,
        scope: &JobScope,
        limit: Option<usize>,
        active_only: bool,
    ) -> Result<Vec<JobSummary>, JobsError> {
        let key = scope_key(scope);
        let mut table = self.lock_table().map_err(|e| map_error(&e))?;
        table.evict(&self.config);
        let cap = limit.unwrap_or(64).clamp(
            1,
            self.config
                .max_retained_results
                .saturating_add(self.config.max_concurrent_processes),
        );
        Ok(table
            .order
            .iter()
            .filter_map(|id| table.entries.get(id))
            .filter(|entry| visible_to(Some(&key), None, entry))
            .filter(|entry| !active_only || matches!(entry.state, JobState::Running { .. }))
            .take(cap)
            .map(summary_of)
            .collect())
    }

    async fn inspect(&self, scope: &JobScope, job_id: JobId) -> Result<JobSummary, JobsError> {
        let key = scope_key(scope);
        let id = to_shell_id(job_id);
        let mut table = self.lock_table().map_err(|e| map_error(&e))?;
        table.evict(&self.config);
        table
            .entries
            .get(&id)
            .filter(|entry| visible_to(Some(&key), None, entry))
            .map(summary_of)
            .ok_or(JobsError::NotFound)
    }

    async fn read_output(
        &self,
        scope: &JobScope,
        job_id: JobId,
        stream: Option<OutputStream>,
        cursor: u64,
        max_bytes: Option<usize>,
    ) -> Result<JobOutputChunk, JobsError> {
        let key = scope_key(scope);
        let id = to_shell_id(job_id);
        let channel = stream.unwrap_or(OutputStream::Combined);
        let max_cap = self
            .config
            .limits
            .pty
            .max_read_chunk_bytes
            .max(DEFAULT_OUTPUT_CHUNK_BYTES);
        let limit = max_bytes.unwrap_or(DEFAULT_OUTPUT_CHUNK_BYTES).min(max_cap);
        let (terminal, pipe_data) = {
            let mut table = self.lock_table().map_err(|e| map_error(&e))?;
            table.evict(&self.config);
            let entry = table
                .entries
                .get(&id)
                .filter(|e| visible_to(Some(&key), None, e))
                .ok_or(JobsError::NotFound)?;
            match &entry.state {
                JobState::Running {
                    terminal, reader, ..
                } => {
                    if let Some(term) = terminal {
                        (Some(term.clone()), None)
                    } else {
                        let snap = reader.snapshot();
                        (
                            None,
                            Some((snap.stdout, snap.stderr, snap.truncated, false)),
                        )
                    }
                }
                JobState::Finished {
                    terminal, output, ..
                } => {
                    if let Some(term) = terminal {
                        (Some(term.clone()), None)
                    } else {
                        (
                            None,
                            Some((
                                output.stdout.clone(),
                                output.stderr.clone(),
                                output.truncated,
                                true,
                            )),
                        )
                    }
                }
            }
        };
        if let Some(term) = terminal {
            if channel == OutputStream::Secondary {
                return Err(JobsError::Unsupported);
            }
            let proj = term.read(cursor, Some(limit), TerminalView::Text);
            return match proj {
                ShellProjection::Text {
                    text,
                    next_cursor,
                    gap,
                    eof,
                    ..
                } => Ok(JobOutputChunk {
                    job_id,
                    stream: channel,
                    cursor,
                    next_cursor,
                    data: text,
                    gap,
                    eof,
                }),
                _ => Err(JobsError::Unavailable),
            };
        }
        let Some((stdout, stderr, truncated, finished)) = pipe_data else {
            return Err(JobsError::Unavailable);
        };
        let text = match channel {
            OutputStream::Primary => stdout,
            OutputStream::Secondary => stderr,
            OutputStream::Combined => combined_text(&stdout, &stderr),
        };
        Ok(slice_utf8(
            job_id, channel, &text, cursor, limit, truncated, finished,
        ))
    }

    async fn wait(
        &self,
        scope: &JobScope,
        job_id: JobId,
        timeout: Option<Duration>,
        cancel: CancellationToken,
    ) -> Result<JobSummary, JobsError> {
        let key = scope_key(scope);
        let id = to_shell_id(job_id);
        let bound = timeout
            .unwrap_or(self.config.limits.default_timeout)
            .min(self.config.limits.max_timeout);
        let mut done_rx = {
            let mut table = self.lock_table().map_err(|e| map_error(&e))?;
            table.evict(&self.config);
            let entry = table
                .entries
                .get(&id)
                .filter(|e| visible_to(Some(&key), None, e))
                .ok_or(JobsError::NotFound)?;
            match &entry.state {
                JobState::Finished { .. } => return Ok(summary_of(entry)),
                JobState::Running { .. } => entry.done_tx.subscribe(),
            }
        };
        let snap = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(JobsError::Cancelled),
            res = tokio::time::timeout(bound, done_rx.wait_for(Option::is_some)) => {
                res.map_err(|_| JobsError::TimedOut)?
                    .map_err(|_| JobsError::Unavailable)?
                    .clone()
                    .ok_or(JobsError::Unavailable)?
            }
        };
        Ok(summary_from_terminal(id, &snap))
    }

    async fn cancel(&self, scope: &JobScope, job_id: JobId) -> Result<JobCancelOutcome, JobsError> {
        let key = scope_key(scope);
        match self.cancel(Some(&key), None, to_shell_id(job_id)) {
            Ok(CancelOutcome::Signalled { job_id }) => Ok(JobCancelOutcome::Signalled {
                job_id: to_api_id(job_id),
            }),
            Ok(CancelOutcome::AlreadyFinished { job_id }) => {
                Ok(JobCancelOutcome::AlreadyFinished {
                    job_id: to_api_id(job_id),
                })
            }
            Err(err) => Err(map_error(&err)),
        }
    }

    async fn detach(&self, scope: &JobScope, job_id: JobId) -> Result<JobDetachOutcome, JobsError> {
        if !self.config.background_enabled {
            return Err(JobsError::Unsupported);
        }
        let key = scope_key(scope);
        let id = to_shell_id(job_id);
        let mut table = self.lock_table().map_err(|e| map_error(&e))?;
        table.evict(&self.config);
        let entry = table
            .entries
            .get_mut(&id)
            .filter(|e| visible_to(Some(&key), None, e))
            .ok_or(JobsError::NotFound)?;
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
                    Ok(JobDetachOutcome::Detached {
                        job: summary_of(entry),
                    })
                } else {
                    Ok(JobDetachOutcome::AlreadyDetached {
                        job: summary_of(entry),
                    })
                }
            }
            JobState::Finished { .. } => Ok(JobDetachOutcome::AlreadyFinished {
                job: summary_of(entry),
            }),
        }
    }
}
