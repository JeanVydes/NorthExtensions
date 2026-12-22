//! Formatting and rendering helpers for `north-shell` job outputs and
//! completion notifications.

use crate::types::{JobId, JobView, ShellError};
use norte_core::{Part, ToolOutput};
use norte_tools::{ShellCode, ShellOutput};
use serde::Serialize;

#[derive(Serialize)]
struct FinishedShellWire<'a> {
    job_id: JobId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
    #[serde(flatten)]
    output: &'a ShellOutput,
}

#[expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "ToolOutput.structured encodes typed wire DTOs at the tool boundary"
)]
fn encode_structured(value: &impl Serialize) -> Result<serde_json::Value, ShellError> {
    serde_json::to_value(value).map_err(|_| ShellError::Internal)
}

fn code_label(code: ShellCode) -> &'static str {
    match code {
        ShellCode::Success => "success",
        ShellCode::NonZeroExit => "non_zero_exit",
        ShellCode::Signaled => "signaled",
        ShellCode::Timeout => "timeout",
        ShellCode::Cancelled => "cancelled",
        ShellCode::Detached => "detached",
        ShellCode::SpawnFailed => "spawn_failed",
        ShellCode::InvalidInput => "invalid_input",
        ShellCode::IoError => "io_error",
        _ => "unknown",
    }
}

pub(super) fn render_detached_view(id: JobId, view: &JobView) -> Result<ToolOutput, ShellError> {
    let structured = encode_structured(view)?;
    let mut text = format!("Shell job {id} is running in background (detached).");
    if !view.stdout.is_empty() {
        text.push('\n');
        text.push_str(&view.stdout);
    }
    if !view.stderr.is_empty() {
        text.push_str("\nstderr:\n");
        text.push_str(&view.stderr);
    }
    if view.stdout.is_empty() && view.stderr.is_empty() {
        text.push_str("\nUse manage_jobs to inspect, wait for, or cancel it.");
    }
    Ok(ToolOutput {
        parts: vec![Part::text(text)],
        structured: Some(structured),
        is_error: false,
    })
}

pub(super) fn render_with_job(
    id: JobId,
    output: &ShellOutput,
    pid: Option<u32>,
) -> Result<ToolOutput, ShellError> {
    let wire = FinishedShellWire {
        job_id: id,
        pid,
        output,
    };
    let structured = encode_structured(&wire)?;
    let exit_part = output
        .exit_code
        .map_or_else(String::new, |code| format!(" (exit {code})"));
    let mut body = format!(
        "[job {id}] {}{exit_part}\n{}",
        code_label(output.code),
        output.stdout
    );
    if !output.stderr.is_empty() {
        body.push_str("\nstderr:\n");
        body.push_str(&output.stderr);
    }
    Ok(ToolOutput {
        parts: vec![Part::text(body)],
        structured: Some(structured),
        is_error: !matches!(output.code, ShellCode::Success | ShellCode::Detached),
    })
}

pub(super) fn format_completion(id: JobId, output: &ShellOutput) -> String {
    let exit_part = output
        .exit_code
        .map_or_else(String::new, |code| format!(", exit {code}"));
    format!(
        "Background shell job {id} finished: {}{exit_part}, {} ms.\nstdout:\n{}\nstderr:\n{}",
        code_label(output.code),
        output.duration_ms,
        output.stdout,
        output.stderr
    )
}
