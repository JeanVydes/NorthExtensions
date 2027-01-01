//! Typed identities, job lifecycle states, and control outcomes for `north-shell`.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use super::pty::{ShellCode, ShellMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;
use uuid::Uuid;

/// Stable unique identity of one supervised shell job (foreground or background).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct JobId(#[schemars(with = "String")] Uuid);

impl JobId {
    /// Allocates a fresh time-ordered job identifier.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    /// Wraps an existing UUID as a [`JobId`].
    #[must_use]
    pub const fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    /// Returns the underlying UUID (used as stable notification deduplication ID).
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl FromStr for JobId {
    type Err = ShellError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value)
            .map(Self)
            .map_err(|_| ShellError::InvalidJobId)
    }
}

/// Errors returned by the Shell job registry and control operations.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ShellError {
    /// Invalid job identifier syntax.
    #[error("invalid job id")]
    InvalidJobId,
    /// Unknown, inaccessible, or evicted job identifier.
    #[error("job not found")]
    NotFound,
    /// Concurrent process limit reached before spawning.
    #[error("maximum concurrent shell processes reached")]
    Capacity,
    /// Background/detached execution is disabled by extension configuration.
    #[error("background shell jobs are disabled")]
    BackgroundDisabled,
    /// Interactive PTY execution is disabled by extension configuration.
    #[error("interactive PTY mode is disabled")]
    PtyDisabled,
    /// Interactive terminal operation targeted a pipe-mode job.
    #[error("interactive terminal control is unavailable for pipe-mode jobs")]
    NotPty,
    /// Write payload exceeded `pty.max_write_bytes`.
    #[error("write payload exceeds configured maximum ({limit} bytes)")]
    WriteTooLarge {
        /// Configured single-write ceiling.
        limit: usize,
    },
    /// Pending PTY write queue is full.
    #[error("pending PTY write queue is full")]
    Backpressure,
    /// PTY input channel has already closed or finished.
    #[error("PTY input channel is closed")]
    Closed,
    /// Extension is shutting down and rejects new processes.
    #[error("shell extension is shutting down")]
    ShuttingDown,
    /// Wait timed out while the job is still running.
    #[error("timed out waiting for shell job")]
    TimedOut,
    /// Caller cancelled an in-flight wait without cancelling the job.
    #[error("shell job wait cancelled")]
    Cancelled,
    /// Internal synchronization failure.
    #[error("shell job registry unavailable")]
    Internal,
}

/// Current phase of one shell job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    /// Process is running and its originating tool call is still waiting.
    RunningAttached,
    /// Process is running independently of any tool call.
    RunningDetached,
    /// Process has exited and its resources were collected.
    Finished,
}

/// Lightweight metadata view returned by `JobAction::List`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobSummary {
    /// Originating native tool-call identifier, when started by a model tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Bounded command string submitted to the shell interpreter.
    #[serde(default)]
    pub command: String,
    /// Stable job identity.
    pub job_id: JobId,
    /// Current lifecycle phase.
    pub phase: JobPhase,
    /// Process I/O backend (`pipes` or `pty`).
    #[serde(default)]
    pub mode: ShellMode,
    /// Operating-system PID while available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Whether this job ever transitioned to detached mode.
    pub detached: bool,
    /// Terminal shell status code once finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub code: Option<ShellCode>,
    /// Process exit code once finished, when exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Elapsed milliseconds since process start.
    pub duration_ms: u64,
    /// Total output bytes observed across both streams.
    pub bytes_read: usize,
    /// Whether any output was truncated.
    pub truncated: bool,
}

/// Canonical single-job view exposed by `shell`, `manage_jobs`, and `north.shell.jobs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobView {
    /// Originating native tool-call identifier, when started by a model tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Bounded command string submitted to the shell interpreter.
    #[serde(default)]
    pub command: String,
    /// Stable job identity.
    pub job_id: JobId,
    /// Current lifecycle phase.
    pub phase: JobPhase,
    /// Process I/O backend (`pipes` or `pty`).
    #[serde(default)]
    pub mode: ShellMode,
    /// Operating-system PID while available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Whether this job ever transitioned to detached mode.
    pub detached: bool,
    /// Terminal shell status code (or `detached` while still running).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub code: Option<ShellCode>,
    /// Process exit code once finished, when exited normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Terminating signal once finished, when killed by signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Elapsed milliseconds since process start.
    pub duration_ms: u64,
    /// Total output bytes observed across both streams.
    pub bytes_read: usize,
    /// Whether any output was truncated.
    pub truncated: bool,
    /// Optional human-readable diagnostic reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Bounded, redacted stdout snapshot or final stdout.
    pub stdout: String,
    /// Bounded, redacted stderr snapshot or final stderr.
    pub stderr: String,
}

/// Result of requesting a live detach on an existing shell job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum DetachOutcome {
    /// Job transitioned from attached to detached and continues running.
    Detached {
        /// Snapshot captured at the moment of detach.
        job: JobView,
    },
    /// Job was already detached.
    AlreadyDetached {
        /// Current view of the detached job.
        job: JobView,
    },
    /// Job finished before detach won the race.
    AlreadyFinished {
        /// Settled terminal view.
        job: JobView,
    },
}

/// Result of requesting cancellation of a shell job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CancelOutcome {
    /// Cancellation signal sent to the job's own process token.
    Signalled {
        /// Job identifier.
        job_id: JobId,
    },
    /// Job had already finished.
    AlreadyFinished {
        /// Job identifier.
        job_id: JobId,
    },
}
