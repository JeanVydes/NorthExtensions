//! Internal job action accepted by the shell registry.
//!
//! This is the internal superset of the stable wire requests; it is not part
//! of the public client contract.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use north_shell_contract::{JobId, PtySize, ShellControlKey, TerminalInput, TerminalView};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
