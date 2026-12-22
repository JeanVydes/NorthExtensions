//! Formatting and rendering helpers for `north-shell` job outputs and
//! completion notifications.

use crate::types::{JobId, JobView, ShellError};
use norte_core::{Part, ToolOutput};
use norte_tools::{ShellCode, ShellOutput, ShellSnapshotReader};
use serde::Serialize;

#[derive(Serialize)]
struct DetachedShellWire<'a> {
    job_id: String,
    code: &'static str,
    pid: Option<u32>,
    stdout: &'a str,
    stderr: &'a str,
    bytes_read: usize,
    truncated: bool,
}

#[derive(Serialize)]
struct FinishedShellWire<'a> {
    job_id: String,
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

pub(super) fn detached_shell_output(
    id: JobId,
    reader: &ShellSnapshotReader,
    pid: Option<u32>,
) -> Result<ToolOutput, ShellError> {
    let snap = reader.snapshot();
    let wire = DetachedShellWire {
        job_id: id.to_string(),
        code: "detached",
        pid,
        stdout: &snap.stdout,
        stderr: &snap.stderr,
        bytes_read: snap.bytes_read,
        truncated: snap.truncated,
    };
    let structured = encode_structured(&wire)?;
    let text = format!(
        "Shell job {id} is running in background (detached).\n{}",
        if snap.stdout.is_empty() && snap.stderr.is_empty() {
            "Use manage_jobs to inspect, wait for, or cancel it."
        } else {
            &snap.stdout
        }
    );
    Ok(ToolOutput {
        parts: vec![Part::text(text)],
        structured: Some(structured),
        is_error: false,
    })
}

pub(super) fn render_detached_view(id: JobId, view: &JobView) -> Result<ToolOutput, ShellError> {
    let structured = encode_structured(view)?;
    let text = format!("Shell job {id} detached and still running.");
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
        job_id: id.to_string(),
        pid,
        output,
    };
    let structured = encode_structured(&wire)?;
    let body = format!(
        "[job {id}] {:?} (exit {:?})\n{}{}",
        output.code,
        output.exit_code,
        output.stdout,
        if output.stderr.is_empty() {
            String::new()
        } else {
            format!("\nstderr:\n{}", output.stderr)
        }
    );
    Ok(ToolOutput {
        parts: vec![Part::text(body)],
        structured: Some(structured),
        is_error: !matches!(output.code, ShellCode::Success | ShellCode::Detached),
    })
}

pub(super) fn format_completion(id: JobId, output: &ShellOutput) -> String {
    format!(
        "Background shell job {id} finished: {:?} (exit {:?}, {} ms).\nstdout:\n{}\nstderr:\n{}",
        output.code, output.exit_code, output.duration_ms, output.stdout, output.stderr
    )
}
