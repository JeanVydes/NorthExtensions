//! Formatting and rendering helpers for `north-shell` job outputs and
//! completion notifications, reusing Norte SDK's [`PlainShellRenderer`].

use crate::contract::{JobId, JobView, ShellError};
use norte_core::{Part, ToolOutput};
use norte_tools::{PlainShellRenderer, ShellCode as SdkCode, ShellOutput, ShellRenderer};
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

pub(super) fn render_detached_view(id: JobId, view: &JobView) -> Result<ToolOutput, ShellError> {
    let structured = encode_structured(view)?;
    let finished = view.phase == crate::contract::JobPhase::Finished;
    let is_error = finished
        && !matches!(
            view.code,
            Some(crate::contract::ShellCode::Success | crate::contract::ShellCode::Detached)
        );
    let mut text = if finished {
        match view.code {
            Some(code) => format!("Shell job {id} finished ({code:?})."),
            None => format!("Shell job {id} finished."),
        }
    } else {
        format!("Shell job {id} is running in background (detached).")
    };
    if !view.stdout.is_empty() {
        text.push('\n');
        text.push_str(&view.stdout);
    }
    if !view.stderr.is_empty() {
        text.push_str("\nstderr:\n");
        text.push_str(&view.stderr);
    }
    if !finished && view.stdout.is_empty() && view.stderr.is_empty() {
        text.push_str("\nUse manage_jobs to inspect, wait for, or cancel it.");
    }
    Ok(ToolOutput {
        parts: vec![Part::text(text)],
        structured: Some(structured),
        is_error,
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
    let mut body = match pid {
        Some(pid) => format!("job_id: {id}\npid: {pid}\n"),
        None => format!("job_id: {id}\n"),
    };
    body.push_str(&PlainShellRenderer.render(output));
    Ok(ToolOutput {
        parts: vec![Part::text(body)],
        structured: Some(structured),
        is_error: !matches!(output.code, SdkCode::Success | SdkCode::Detached),
    })
}

pub(super) fn format_completion(id: JobId, output: &ShellOutput) -> String {
    format!(
        "Background shell job {id} finished.\n{}",
        PlainShellRenderer.render(output)
    )
}

pub(super) fn bound_command(script: &str) -> String {
    const MAX_BYTES: usize = 1024;
    if script.len() <= MAX_BYTES {
        return script.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in script.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > MAX_BYTES {
            break;
        }
        end = next;
    }
    script.get(..end).unwrap_or_default().to_owned()
}
