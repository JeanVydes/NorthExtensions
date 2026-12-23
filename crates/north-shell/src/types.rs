//! Typed identities, job lifecycle states, and control outcomes for `north-shell`.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use norte_tools::ShellCode;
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

    /// Returns the underlying UUID (used as stable notification deduplication ID).
    #[must_use]
    pub fn as_uuid(self) -> Uuid {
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
    /// Stable job identity.
    pub job_id: JobId,
    /// Current lifecycle phase.
    pub phase: JobPhase,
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
    /// Stable job identity.
    pub job_id: JobId,
    /// Current lifecycle phase.
    pub phase: JobPhase,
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

/// Control request accepted by both `manage_jobs` and RAEP `north.shell.jobs`.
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
