//! Typed interactive terminal action, query, and response DTOs for `north-shell`.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use crate::types::{CancelOutcome, DetachOutcome, JobId, JobSummary, JobView};
use norte_tools::{PtySize, ShellControlKey, ShellProjection, TerminalView};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Typed input payload sent to an active PTY job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "input", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerminalInput {
    /// UTF-8 text written verbatim to the PTY (never logged).
    Text {
        /// Text payload to write.
        text: String,
    },
    /// Raw byte sequence written verbatim to the PTY (never logged).
    Bytes {
        /// Byte values (`0..=255`) to write.
        bytes: Vec<u8>,
    },
}

impl TerminalInput {
    /// Extracts the owned bytes without logging their contents.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Text { text } => text.into_bytes(),
            Self::Bytes { bytes } => bytes,
        }
    }
}

/// Control request accepted by both `manage_jobs` and internal callers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobAction {
    /// Returns full status and output for one job.
    Status {
        /// Target job ID.
        job_id: JobId,
    },
    /// Returns bounded redacted stdout/stderr captured for one job.
    Output {
        /// Target job ID.
        job_id: JobId,
    },
    /// Reads an incremental bounded terminal projection from `cursor`.
    Read {
        /// Target job ID.
        job_id: JobId,
        /// Absolute byte offset to read from.
        #[serde(default)]
        cursor: u64,
        /// Optional maximum bytes returned (clamped to host `pty.max_read_chunk_bytes`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<usize>,
        /// Projection format (`raw`, `text`, or `screen`).
        #[serde(default)]
        view: TerminalView,
    },
    /// Waits up to `timeout_ms` for output past `cursor` or EOF.
    WaitOutput {
        /// Target job ID.
        job_id: JobId,
        /// Absolute byte offset to wait past.
        #[serde(default)]
        cursor: u64,
        /// Optional bounded wait duration in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// Writes text or bytes to an active PTY job.
    Write {
        /// Target job ID.
        job_id: JobId,
        /// Text or raw byte payload.
        payload: TerminalInput,
    },
    /// Sends a typed control key to an active PTY job.
    SendKey {
        /// Target job ID.
        job_id: JobId,
        /// Canonical control key.
        key: ShellControlKey,
    },
    /// Sends `Ctrl+C` to an active PTY job without cancelling the job itself.
    Interrupt {
        /// Target job ID.
        job_id: JobId,
    },
    /// Resizes an active PTY job and its virtual screen projection.
    Resize {
        /// Target job ID.
        job_id: JobId,
        /// Requested terminal dimensions (clamped to host limits).
        size: PtySize,
    },
    /// Waits up to `timeout_ms` for one job to reach terminal state.
    Wait {
        /// Target job ID.
        job_id: JobId,
        /// Optional bounded wait duration in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// Detaches an attached foreground job so its originating tool call returns
    /// immediately while the process keeps running under `north-shell`.
    Detach {
        /// Target job ID.
        job_id: JobId,
    },
    /// Signals idempotent termination of one job's process group.
    Cancel {
        /// Target job ID.
        job_id: JobId,
    },
    /// Lists lightweight metadata for active and retained jobs up to `limit`.
    List {
        /// Optional upper bound on returned entries.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
}

/// Read-only query payload for `north.shell.query` `0.1.0`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobQuery {
    /// Returns full status and output for one job.
    Status {
        /// Target job ID.
        job_id: JobId,
    },
    /// Returns bounded redacted stdout/stderr captured for one job.
    Output {
        /// Target job ID.
        job_id: JobId,
    },
    /// Reads an incremental bounded terminal projection from `cursor`.
    Read {
        /// Target job ID.
        job_id: JobId,
        /// Absolute byte offset to read from.
        #[serde(default)]
        cursor: u64,
        /// Optional maximum bytes returned (clamped to host limits).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<usize>,
        /// Projection format (`raw`, `text`, or `screen`).
        #[serde(default)]
        view: TerminalView,
    },
    /// Lists lightweight metadata for active and retained jobs up to `limit`.
    List {
        /// Optional upper bound on returned entries.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
}

/// Mutating/waiting control payload for `north.shell.jobs` `0.1.0`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobControl {
    /// Waits up to `timeout_ms` for output past `cursor` or EOF.
    WaitOutput {
        /// Target job ID.
        job_id: JobId,
        /// Absolute byte offset to wait past.
        #[serde(default)]
        cursor: u64,
        /// Optional bounded wait duration in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// Writes text or bytes to an active PTY job.
    Write {
        /// Target job ID.
        job_id: JobId,
        /// Text or raw byte payload.
        payload: TerminalInput,
    },
    /// Sends a typed control key to an active PTY job.
    SendKey {
        /// Target job ID.
        job_id: JobId,
        /// Canonical control key.
        key: ShellControlKey,
    },
    /// Sends `Ctrl+C` to an active PTY job without cancelling the job itself.
    Interrupt {
        /// Target job ID.
        job_id: JobId,
    },
    /// Resizes an active PTY job and its virtual screen projection.
    Resize {
        /// Target job ID.
        job_id: JobId,
        /// Requested terminal dimensions (clamped to host limits).
        size: PtySize,
    },
    /// Waits up to `timeout_ms` for one job to reach terminal state.
    Wait {
        /// Target job ID.
        job_id: JobId,
        /// Optional bounded wait duration in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// Detaches an attached foreground job so its originating tool call returns
    /// immediately while the process keeps running under `north-shell`.
    Detach {
        /// Target job ID.
        job_id: JobId,
    },
    /// Signals idempotent termination of one job's process group.
    Cancel {
        /// Target job ID.
        job_id: JobId,
    },
}

/// Response returned by `north.shell.jobs`, `north.shell.query`, and `manage_jobs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobResponse {
    /// Single job view (status, output, or wait completion).
    Job(JobView),
    /// Incremental bounded terminal projection (`raw`, `text`, or `screen`).
    Projection {
        /// Target job ID.
        job_id: JobId,
        /// Bounded terminal projection.
        projection: ShellProjection,
    },
    /// Result of waiting for new terminal output or EOF.
    WaitOutput {
        /// Target job ID.
        job_id: JobId,
        /// Whether new bytes or EOF became available before timeout.
        ready: bool,
        /// Current absolute cursor offset.
        cursor: u64,
    },
    /// Acknowledgement that an interactive PTY control operation was **accepted
    /// into the bounded ordered queue** (not a guarantee that the OS write or
    /// resize succeeded if the process exits before the writer drains it).
    Control {
        /// Target job ID.
        job_id: JobId,
    },
    /// Outcome of a detach request.
    Detach(DetachOutcome),
    /// Outcome of a cancel request.
    Cancel(CancelOutcome),
    /// Bounded metadata list of active and retained jobs.
    List {
        /// Active and retained job summaries in newest-first order.
        jobs: Vec<JobSummary>,
    },
}
