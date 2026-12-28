//! Projections from internal job entries to public `JobView` and `JobSummary`.

use super::table::{JobEntry, JobState, TerminalSnapshot};
use crate::bridge::{code_to_wire, mode_to_wire};
use crate::contract::{JobId, JobPhase, JobSummary, JobView};
use norte_tools::{ShellCode, ShellMode, ShellOutput, ShellSnapshot};

pub(super) fn running(
    entry: &JobEntry,
    attached: bool,
    detached: bool,
    mode: ShellMode,
    pid: Option<u32>,
    snap: ShellSnapshot,
) -> JobView {
    JobView {
        job_id: entry.id,
        call_id: entry.call_id.clone(),
        command: entry.command.clone(),
        phase: if attached {
            JobPhase::RunningAttached
        } else {
            JobPhase::RunningDetached
        },
        mode: mode_to_wire(mode),
        pid,
        detached,
        code: (!attached).then_some(code_to_wire(ShellCode::Detached)),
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

#[allow(
    clippy::too_many_arguments,
    reason = "projects every retained terminal job field and origin metadata into JobView"
)]
pub(super) fn finished(
    id: JobId,
    call_id: Option<String>,
    command: String,
    detached: bool,
    mode: ShellMode,
    pid: Option<u32>,
    output: &ShellOutput,
) -> JobView {
    JobView {
        job_id: id,
        call_id,
        command,
        phase: JobPhase::Finished,
        mode: mode_to_wire(mode),
        pid,
        detached,
        code: Some(code_to_wire(output.code)),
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

pub(super) fn from_terminal(id: JobId, snap: &TerminalSnapshot) -> JobView {
    finished(
        id,
        snap.call_id.clone(),
        snap.command.clone(),
        snap.detached,
        snap.mode,
        snap.pid,
        &snap.output,
    )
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
            } => running(
                self,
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
            } => finished(
                self.id,
                self.call_id.clone(),
                self.command.clone(),
                *detached_ever,
                *mode,
                *pid,
                output,
            ),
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
                    call_id: self.call_id.clone(),
                    command: self.command.clone(),
                    phase: if *attached {
                        JobPhase::RunningAttached
                    } else {
                        JobPhase::RunningDetached
                    },
                    mode: mode_to_wire(*mode),
                    pid: *pid,
                    detached: *detached_ever,
                    code: (!*attached).then_some(code_to_wire(ShellCode::Detached)),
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
                call_id: self.call_id.clone(),
                command: self.command.clone(),
                phase: JobPhase::Finished,
                mode: mode_to_wire(*mode),
                pid: *pid,
                detached: *detached_ever,
                code: Some(code_to_wire(output.code)),
                exit_code: output.exit_code,
                duration_ms: output.duration_ms,
                bytes_read: output.bytes_read,
                truncated: output.truncated,
            },
        }
    }
}
