//! Projections from internal job entries to public `JobView` and `JobSummary`.

use super::table::{JobEntry, JobState, TerminalSnapshot};
use crate::types::{JobId, JobPhase, JobSummary, JobView};
use norte_tools::{ShellCode, ShellMode, ShellOutput, ShellSnapshot};

impl JobView {
    pub(crate) fn running(
        id: JobId,
        attached: bool,
        detached: bool,
        mode: ShellMode,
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
            mode,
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
        mode: ShellMode,
        pid: Option<u32>,
        output: &ShellOutput,
    ) -> Self {
        Self {
            job_id: id,
            phase: JobPhase::Finished,
            mode,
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

    pub(super) fn from_terminal(id: JobId, snap: &TerminalSnapshot) -> Self {
        Self::finished(id, snap.detached, snap.mode, snap.pid, &snap.output)
    }
}

impl JobEntry {
    pub(super) fn view(&self) -> JobView {
        match &self.state {
            JobState::Running {
                attached,
                detached_ever,
                mode,
                pid,
                reader,
                ..
            } => JobView::running(
                self.id,
                *attached,
                *detached_ever,
                *mode,
                *pid,
                reader.snapshot(),
            ),
            JobState::Finished {
                output,
                detached_ever,
                mode,
                pid,
                ..
            } => JobView::finished(self.id, *detached_ever, *mode, *pid, output),
        }
    }

    pub(super) fn summary(&self) -> JobSummary {
        match &self.state {
            JobState::Running {
                attached,
                detached_ever,
                mode,
                pid,
                reader,
                ..
            } => {
                let snap = reader.snapshot();
                JobSummary {
                    job_id: self.id,
                    phase: if *attached {
                        JobPhase::RunningAttached
                    } else {
                        JobPhase::RunningDetached
                    },
                    mode: *mode,
                    pid: *pid,
                    detached: *detached_ever,
                    code: (!*attached).then_some(ShellCode::Detached),
                    exit_code: None,
                    duration_ms: snap.duration_ms,
                    bytes_read: snap.bytes_read,
                    truncated: snap.truncated,
                }
            }
            JobState::Finished {
                output,
                detached_ever,
                mode,
                pid,
                ..
            } => JobSummary {
                job_id: self.id,
                phase: JobPhase::Finished,
                mode: *mode,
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
