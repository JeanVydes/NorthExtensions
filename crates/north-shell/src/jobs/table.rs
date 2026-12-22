//! Bounded job storage with retention eviction by count, age, and bytes.

use crate::config::ShellConfig;
use crate::types::{JobId, JobView};
use norte_core::{Cancellation, CorrelationId};
use norte_tools::{ShellOutput, ShellSnapshotReader};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Notify;

pub(super) enum JobState {
    Running {
        attached: bool,
        detached_ever: bool,
        pid: Option<u32>,
        reader: ShellSnapshotReader,
        cancel: Cancellation,
        detach_notify: Arc<Notify>,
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
    pub(super) done: Arc<Notify>,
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
            } => JobView::finished(self.id, *detached_ever, *pid, output.clone()),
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

    pub(super) fn mark_finished(
        &mut self,
        id: JobId,
        output: ShellOutput,
        config: &ShellConfig,
    ) -> (bool, Option<CorrelationId>) {
        let mut notify_target = (false, None);
        let bytes = output
            .stdout
            .len()
            .saturating_add(output.stderr.len())
            .saturating_add(std::mem::size_of::<ShellOutput>());
        if let Some(entry) = self.entries.get_mut(&id) {
            let (detached_ever, pid) = match &entry.state {
                JobState::Running {
                    detached_ever, pid, ..
                } => (*detached_ever, *pid),
                JobState::Finished { .. } => return notify_target,
            };
            entry.state = JobState::Finished {
                output,
                detached_ever,
                pid,
                finished_at: Instant::now(),
                retained_bytes: bytes,
            };
            entry.done.notify_waiters();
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
            }
            self.order.retain(|item| *item != oldest);
        }
    }
}
