//! Bounded job storage with retention eviction by count, age, and bytes.

use crate::config::ShellConfig;
use crate::types::{JobId, JobPhase, JobSummary, JobView};
use norte_core::{Cancellation, CorrelationId};
use norte_tools::{ShellCode, ShellOutput, ShellSnapshot, ShellSnapshotReader};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;
use tokio::sync::watch;

impl JobView {
    pub(crate) fn running(
        id: JobId,
        attached: bool,
        detached: bool,
        pid: Option<u32>,
        snap: ShellSnapshot,
    ) -> Self {
        Self {
            job_id: id,
            phase: if attached {
                JobPhase::RunningAttached
            } else {
                JobPhase::RunningDetached
            },
            pid,
            detached,
            code: (!attached).then_some(ShellCode::Detached),
            exit_code: None,
            signal: None,
            duration_ms: snap.duration_ms,
            bytes_read: snap.bytes_read,
            truncated: snap.truncated,
            reason: None,
            stdout: snap.stdout,
            stderr: snap.stderr,
        }
    }

    pub(crate) fn finished(
        id: JobId,
        detached: bool,
        pid: Option<u32>,
        output: &ShellOutput,
    ) -> Self {
        Self {
            job_id: id,
            phase: JobPhase::Finished,
            pid,
            detached,
            code: Some(output.code),
            exit_code: output.exit_code,
            signal: output.signal,
            duration_ms: output.duration_ms,
            bytes_read: output.bytes_read,
            truncated: output.truncated,
            reason: output.reason.clone(),
            stdout: output.stdout.clone(),
            stderr: output.stderr.clone(),
        }
    }
}

pub(super) enum JobState {
    Running {
        attached: bool,
        detached_ever: bool,
        pid: Option<u32>,
        reader: ShellSnapshotReader,
        cancel: Cancellation,
        detach_tx: watch::Sender<bool>,
    },
    Finished {
        output: ShellOutput,
        detached_ever: bool,
        pid: Option<u32>,
        finished_at: Instant,
        retained_bytes: usize,
    },
}

pub(super) struct JobEntry {
    pub(super) id: JobId,
    pub(super) correlation: Option<CorrelationId>,
    pub(super) done_tx: watch::Sender<Option<ShellOutput>>,
    pub(super) state: JobState,
}

impl JobEntry {
    pub(super) fn view(&self) -> JobView {
        match &self.state {
            JobState::Running {
                attached,
                detached_ever,
                pid,
                reader,
                ..
            } => JobView::running(self.id, *attached, *detached_ever, *pid, reader.snapshot()),
            JobState::Finished {
                output,
                detached_ever,
                pid,
                ..
            } => JobView::finished(self.id, *detached_ever, *pid, output),
        }
    }

    pub(super) fn summary(&self) -> JobSummary {
        match &self.state {
            JobState::Running {
                attached,
                detached_ever,
                pid,
                reader,
                ..
            } => {
                let snap = reader.snapshot();
                JobSummary {
                    job_id: self.id,
                    phase: if *attached {
                        crate::types::JobPhase::RunningAttached
                    } else {
                        crate::types::JobPhase::RunningDetached
                    },
                    pid: *pid,
                    detached: *detached_ever,
                    code: (!*attached).then_some(norte_tools::ShellCode::Detached),
                    exit_code: None,
                    duration_ms: snap.duration_ms,
                    bytes_read: snap.bytes_read,
                    truncated: snap.truncated,
                }
            }
            JobState::Finished {
                output,
                detached_ever,
                pid,
                ..
            } => JobSummary {
                job_id: self.id,
                phase: crate::types::JobPhase::Finished,
                pid: *pid,
                detached: *detached_ever,
                code: Some(output.code),
                exit_code: output.exit_code,
                duration_ms: output.duration_ms,
                bytes_read: output.bytes_read,
                truncated: output.truncated,
            },
        }
    }
}

pub(super) struct JobTable {
    pub(super) shutting_down: bool,
    pub(super) entries: HashMap<JobId, JobEntry>,
    pub(super) order: VecDeque<JobId>,
    pub(super) finished_order: VecDeque<JobId>,
    pub(super) retained_bytes: usize,
}

fn output_bytes(output: &ShellOutput) -> usize {
    let cwd = output.cwd.as_ref().map_or(0, |path| path.as_os_str().len());
    let summary = output.summary.as_ref().map_or(0, String::len);
    let reason = output.reason.as_ref().map_or(0, String::len);
    output
        .stdout
        .len()
        .saturating_add(output.stderr.len())
        .saturating_add(cwd)
        .saturating_add(summary)
        .saturating_add(reason)
        .saturating_add(std::mem::size_of::<ShellOutput>())
}

impl JobTable {
    pub(super) fn new() -> Self {
        Self {
            shutting_down: false,
            entries: HashMap::new(),
            order: VecDeque::new(),
            finished_order: VecDeque::new(),
            retained_bytes: 0,
        }
    }

    pub(super) fn insert_running(&mut self, entry: JobEntry) {
        let id = entry.id;
        self.entries.insert(id, entry);
        self.order.push_front(id);
    }

    pub(super) fn insert_failed(
        &mut self,
        id: JobId,
        correlation: Option<CorrelationId>,
        output: ShellOutput,
        config: &ShellConfig,
    ) {
        let bytes = output_bytes(&output);
        let (done_tx, _) = watch::channel(Some(output.clone()));
        self.entries.insert(
            id,
            JobEntry {
                id,
                correlation,
                done_tx,
                state: JobState::Finished {
                    output,
                    detached_ever: false,
                    pid: None,
                    finished_at: Instant::now(),
                    retained_bytes: bytes,
                },
            },
        );
        self.order.push_front(id);
        self.finished_order.push_back(id);
        self.retained_bytes = self.retained_bytes.saturating_add(bytes);
        self.evict(config);
    }

    pub(super) fn mark_finished(
        &mut self,
        id: JobId,
        output: ShellOutput,
        config: &ShellConfig,
    ) -> (bool, Option<CorrelationId>) {
        let mut notify_target = (false, None);
        let bytes = output_bytes(&output);
        if let Some(entry) = self.entries.get_mut(&id) {
            let (detached_ever, pid) = match &entry.state {
                JobState::Running {
                    detached_ever, pid, ..
                } => (*detached_ever, *pid),
                JobState::Finished { .. } => return notify_target,
            };
            // Deliver terminal output directly to active waiters before eviction can run.
            let _ = entry.done_tx.send(Some(output.clone()));
            entry.state = JobState::Finished {
                output,
                detached_ever,
                pid,
                finished_at: Instant::now(),
                retained_bytes: bytes,
            };
            self.retained_bytes = self.retained_bytes.saturating_add(bytes);
            self.finished_order.push_back(id);
            notify_target = (
                detached_ever && config.notify_on_completion,
                entry.correlation,
            );
        }
        self.evict(config);
        notify_target
    }

    pub(super) fn evict(&mut self, config: &ShellConfig) {
        let now = Instant::now();
        let mut evicted = false;
        while let Some(&oldest) = self.finished_order.front() {
            let expired = self.entries.get(&oldest).is_some_and(|entry| {
                matches!(
                    &entry.state,
                    JobState::Finished { finished_at, .. }
                        if now.saturating_duration_since(*finished_at) >= config.retention
                )
            });
            let over_count = self.finished_order.len() > config.max_retained_results;
            let over_bytes = self.retained_bytes > config.max_retained_output_bytes;
            if !expired && !over_count && !over_bytes {
                break;
            }
            let _ = self.finished_order.pop_front();
            if let Some(removed) = self.entries.remove(&oldest)
                && let JobState::Finished { retained_bytes, .. } = removed.state
            {
                self.retained_bytes = self.retained_bytes.saturating_sub(retained_bytes);
                evicted = true;
            }
        }
        if evicted {
            self.order.retain(|id| self.entries.contains_key(id));
        }
    }
}
