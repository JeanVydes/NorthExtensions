//! Pure projections and bounded UTF-8 slicing helpers for `JobsProvider`.

use super::super::table::{JobEntry, JobState, TerminalSnapshot};
use crate::contract::{JobId as ShellJobId, ShellError};
use norte_tools::{ShellCode as SdkCode, ShellMode, ShellOutput};
use north_operation_api::jobs::{
    JobId, JobOutcome, JobOutputChunk, JobScope, JobStatus, JobSummary, JobsError, OutputStream,
};
use north_tools::context_scope::ToolSessionScope;

pub(super) fn scope_key(scope: &JobScope) -> ToolSessionScope {
    ToolSessionScope {
        subject: scope.principal.subject.as_str().to_owned(),
        tenant: scope
            .principal
            .tenant
            .as_ref()
            .map(|t| t.as_str().to_owned()),
        session: scope.session.as_str().to_owned(),
    }
}

pub(super) const fn to_shell_id(id: JobId) -> ShellJobId {
    ShellJobId::from_uuid(id.as_uuid())
}

pub(super) const fn to_api_id(id: ShellJobId) -> JobId {
    JobId::from_uuid(id.as_uuid())
}

fn map_outcome(output: &ShellOutput, was_shutdown: bool) -> JobOutcome {
    match output.code {
        SdkCode::Success => JobOutcome::Succeeded,
        SdkCode::Cancelled if was_shutdown => JobOutcome::HostShutdown,
        SdkCode::Cancelled => JobOutcome::Cancelled,
        SdkCode::Timeout => JobOutcome::TimedOut,
        _ => JobOutcome::Failed {
            code: output.exit_code,
            signal: output.signal,
            reason: output.reason.clone(),
        },
    }
}

fn parse_call_id(raw: Option<&str>) -> Option<norte_core::CallId> {
    raw.and_then(|s| s.parse().ok())
}

pub(super) fn summary_of(entry: &JobEntry) -> JobSummary {
    match &entry.state {
        JobState::Running {
            cancelling,
            mode,
            reader,
            ..
        } => {
            let snap = reader.snapshot();
            JobSummary {
                id: to_api_id(entry.id),
                execution_id: None,
                call_id: parse_call_id(entry.call_id.as_deref()),
                label: entry.command.clone(),
                lifecycle: entry.lifecycle,
                status: if *cancelling {
                    JobStatus::Cancelling
                } else {
                    JobStatus::Running
                },
                outcome: None,
                elapsed_ms: snap.duration_ms,
                output_bytes: u64::try_from(snap.bytes_read).unwrap_or(u64::MAX),
                output_truncated: snap.truncated,
                interactive: matches!(mode, ShellMode::Pty),
            }
        }
        JobState::Finished {
            output,
            was_shutdown,
            mode,
            ..
        } => JobSummary {
            id: to_api_id(entry.id),
            execution_id: None,
            call_id: parse_call_id(entry.call_id.as_deref()),
            label: entry.command.clone(),
            lifecycle: entry.lifecycle,
            status: JobStatus::Finished,
            outcome: Some(map_outcome(output, *was_shutdown)),
            elapsed_ms: output.duration_ms,
            output_bytes: u64::try_from(output.bytes_read).unwrap_or(u64::MAX),
            output_truncated: output.truncated,
            interactive: matches!(mode, ShellMode::Pty),
        },
    }
}

pub(super) fn summary_from_terminal(id: ShellJobId, snap: &TerminalSnapshot) -> JobSummary {
    JobSummary {
        id: to_api_id(id),
        execution_id: None,
        call_id: parse_call_id(snap.call_id.as_deref()),
        label: snap.command.clone(),
        lifecycle: snap.lifecycle,
        status: JobStatus::Finished,
        outcome: Some(map_outcome(&snap.output, snap.was_shutdown)),
        elapsed_ms: snap.output.duration_ms,
        output_bytes: u64::try_from(snap.output.bytes_read).unwrap_or(u64::MAX),
        output_truncated: snap.output.truncated,
        interactive: matches!(snap.mode, ShellMode::Pty),
    }
}

pub(super) const fn map_error(err: &ShellError) -> JobsError {
    match err {
        ShellError::NotFound | ShellError::InvalidJobId => JobsError::NotFound,
        ShellError::BackgroundDisabled | ShellError::PtyDisabled | ShellError::NotPty => {
            JobsError::Unsupported
        }
        ShellError::TimedOut => JobsError::TimedOut,
        ShellError::Cancelled => JobsError::Cancelled,
        ShellError::ShuttingDown => JobsError::ShuttingDown,
        ShellError::Capacity
        | ShellError::WriteTooLarge { .. }
        | ShellError::Backpressure
        | ShellError::Closed
        | ShellError::Internal => JobsError::Unavailable,
    }
}

pub(super) fn combined_text(stdout: &str, stderr: &str) -> String {
    if stderr.is_empty() {
        stdout.to_owned()
    } else if stdout.is_empty() {
        stderr.to_owned()
    } else if stdout.ends_with('\n') {
        format!("{stdout}{stderr}")
    } else {
        format!("{stdout}\n{stderr}")
    }
}

pub(super) fn slice_utf8(
    job_id: JobId,
    stream: OutputStream,
    text: &str,
    cursor: u64,
    max_bytes: usize,
    truncated: bool,
    finished: bool,
) -> JobOutputChunk {
    let total = text.len();
    let total_u64 = u64::try_from(total).unwrap_or(u64::MAX);
    if cursor >= total_u64 {
        return JobOutputChunk {
            job_id,
            stream,
            cursor,
            next_cursor: total_u64,
            data: String::new(),
            gap: truncated || cursor > total_u64,
            eof: finished,
        };
    }
    let start = usize::try_from(cursor).unwrap_or(total);
    let mut safe_start = start.min(total);
    while safe_start < total && !text.is_char_boundary(safe_start) {
        safe_start = safe_start.saturating_add(1);
    }
    let mut safe_end = safe_start.saturating_add(max_bytes).min(total);
    while safe_end > safe_start && !text.is_char_boundary(safe_end) {
        safe_end = safe_end.saturating_sub(1);
    }
    if safe_end == safe_start && safe_start < total && max_bytes > 0 {
        safe_end = safe_start.saturating_add(1);
        while safe_end < total && !text.is_char_boundary(safe_end) {
            safe_end = safe_end.saturating_add(1);
        }
    }
    JobOutputChunk {
        job_id,
        stream,
        cursor,
        next_cursor: u64::try_from(safe_end).unwrap_or(total_u64),
        data: text
            .get(safe_start..safe_end)
            .unwrap_or_default()
            .to_owned(),
        gap: truncated || safe_start > start,
        eof: finished && safe_end == total,
    }
}
