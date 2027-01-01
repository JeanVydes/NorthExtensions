//! Bounded job storage with retention eviction by count, age, and bytes,
//! single-copy `Arc<ShellOutput>`, and O(1) active correlation tracking.

use crate::config::ShellConfig;
use crate::contract::JobId;
use norte_core::{Cancellation, CorrelationId};
use norte_tools::{ShellMode, ShellOutput, ShellSnapshotReader, TerminalControl, TerminalReader};
use north_operation_api::jobs::JobLifecycle;
use north_tools::context_scope::ToolSessionScope;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;

/// Canonical terminal result broadcast to attached callers and waiters.
#[derive(Clone)]
pub(super) struct TerminalSnapshot {
    pub(super) output: Arc<ShellOutput>,
    pub(super) detached: bool,
    pub(super) lifecycle: JobLifecycle,
    pub(super) was_shutdown: bool,
    pub(super) mode: ShellMode,
    pub(super) pid: Option<u32>,
    pub(super) call_id: Option<String>,
    pub(super) command: String,
}

pub(super) enum JobState {
    Running {
        attached: bool,
        detached_ever: bool,
        cancelling: bool,
        mode: ShellMode,
        pid: Option<u32>,
        reader: Box<ShellSnapshotReader>,
        terminal: Option<TerminalReader>,
        control: Option<TerminalControl>,
        cancel: Cancellation,
        detach_tx: watch::Sender<bool>,
    },
    Finished {
        output: Arc<ShellOutput>,
        detached_ever: bool,
        was_shutdown: bool,
        mode: ShellMode,
        pid: Option<u32>,
        terminal: Option<TerminalReader>,
        finished_at: Instant,
        retained_bytes: usize,
    },
}

pub(super) struct JobEntry {
    pub(super) id: JobId,
    pub(super) owner: Option<ToolSessionScope>,
    pub(super) correlation: Option<CorrelationId>,
    pub(super) call_id: Option<String>,
    pub(super) command: String,
    pub(super) lifecycle: JobLifecycle,
    pub(super) done_tx: watch::Sender<Option<TerminalSnapshot>>,
    pub(super) state: JobState,
}

pub(super) struct JobTable {
    pub(super) shutting_down: bool,
    pub(super) entries: HashMap<JobId, JobEntry>,
    pub(super) order: VecDeque<JobId>,
    pub(super) finished_order: VecDeque<JobId>,
    pub(super) retained_bytes: usize,
    active_correlations: HashMap<CorrelationId, usize>,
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
            active_correlations: HashMap::new(),
        }
    }

    pub(super) fn is_correlation_active(&self, correlation: CorrelationId) -> bool {
        self.active_correlations.contains_key(&correlation)
    }

    pub(super) fn retained_output(&self, id: JobId) -> Option<(CorrelationId, Arc<ShellOutput>)> {
        let entry = self.entries.get(&id)?;
        let correlation = entry.correlation?;
        let JobState::Finished { output, .. } = &entry.state else {
            return None;
        };
        Some((correlation, Arc::clone(output)))
    }

    pub(super) fn insert_running(&mut self, entry: JobEntry) {
        let id = entry.id;
        self.increment_correlation(entry.correlation);
        self.entries.insert(id, entry);
        self.order.push_front(id);
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "records failed job identity, correlation, call_id, and bounded command together"
    )]
    pub(super) fn insert_failed(
        &mut self,
        id: JobId,
        owner: Option<ToolSessionScope>,
        correlation: Option<CorrelationId>,
        call_id: Option<String>,
        command: String,
        lifecycle: JobLifecycle,
        mode: ShellMode,
        output: Arc<ShellOutput>,
        config: &ShellConfig,
    ) {
        let bytes = output_bytes(&output);
        let detached = lifecycle == JobLifecycle::Detached;
        let snap = TerminalSnapshot {
            output: Arc::clone(&output),
            detached,
            lifecycle,
            was_shutdown: false,
            mode,
            pid: None,
            call_id: call_id.clone(),
            command: command.clone(),
        };
        let (done_tx, _) = watch::channel(Some(snap));
        self.increment_correlation(correlation);
        self.entries.insert(
            id,
            JobEntry {
                id,
                owner,
                correlation,
                call_id,
                command,
                lifecycle,
                done_tx,
                state: JobState::Finished {
                    output,
                    detached_ever: detached,
                    was_shutdown: false,
                    mode,
                    pid: None,
                    terminal: None,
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
        output: Arc<ShellOutput>,
        config: &ShellConfig,
    ) -> (bool, Option<CorrelationId>) {
        let mut notify_target = (false, None);
        let bytes = output_bytes(&output);
        if let Some(entry) = self.entries.get_mut(&id) {
            let (detached_ever, cancelling, mode, pid, terminal) = match &entry.state {
                JobState::Running {
                    detached_ever,
                    cancelling,
                    mode,
                    pid,
                    terminal,
                    ..
                } => (*detached_ever, *cancelling, *mode, *pid, terminal.clone()),
                JobState::Finished { .. } => return notify_target,
            };
            let was_shutdown = self.shutting_down
                && !cancelling
                && output.code == norte_tools::ShellCode::Cancelled;
            let terminal_bytes = terminal.as_ref().map_or(0, TerminalReader::retained_bytes);
            let total_bytes = bytes.saturating_add(terminal_bytes);
            let snap = TerminalSnapshot {
                output: Arc::clone(&output),
                detached: detached_ever,
                lifecycle: entry.lifecycle,
                was_shutdown,
                mode,
                pid,
                call_id: entry.call_id.clone(),
                command: entry.command.clone(),
            };
            // Deliver canonical terminal snapshot before eviction can run.
            let _ = entry.done_tx.send(Some(snap));
            entry.state = JobState::Finished {
                output,
                detached_ever,
                was_shutdown,
                mode,
                pid,
                terminal,
                finished_at: Instant::now(),
                retained_bytes: total_bytes,
            };
            self.retained_bytes = self.retained_bytes.saturating_add(total_bytes);
            self.finished_order.push_back(id);
            notify_target = (
                detached_ever && config.notify_on_completion,
                entry.correlation,
            );
        }
        // Eviction runs in JobRegistry::spawn_worker AFTER emit_completion queues
        // any pending notification, preserving correlation liveness across the boundary.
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
            if let Some(removed) = self.entries.remove(&oldest) {
                self.decrement_correlation(removed.correlation);
                if let JobState::Finished { retained_bytes, .. } = removed.state {
                    self.retained_bytes = self.retained_bytes.saturating_sub(retained_bytes);
                    evicted = true;
                }
            }
        }
        if evicted {
            self.order.retain(|id| self.entries.contains_key(id));
        }
    }

    fn increment_correlation(&mut self, correlation: Option<CorrelationId>) {
        if let Some(cid) = correlation {
            let count = self.active_correlations.entry(cid).or_insert(0);
            *count = count.saturating_add(1);
        }
    }

    fn decrement_correlation(&mut self, correlation: Option<CorrelationId>) {
        let Some(cid) = correlation else {
            return;
        };
        if let Some(count) = self.active_correlations.get_mut(&cid) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.active_correlations.remove(&cid);
            }
        }
    }
}
