//! Typed identities, job lifecycle states, and control outcomes for `north-shell`.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use norte_tools::{ShellOutput, ShellSnapshot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;
use uuid::Uuid;

/// Stable unique identity of one supervised shell job (foreground or background).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(Uuid);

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
    /// Unknown or evicted job identifier.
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

/// Snapshot view of one shell job exposed to tools and RAEP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobView {
    /// Stable job identity.
    pub job_id: String,
    /// Current lifecycle phase.
    pub phase: JobPhase,
    /// Operating-system PID while available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Whether this job ever transitioned to detached mode.
    pub detached: bool,
    /// Elapsed milliseconds since process start.
    pub duration_ms: u64,
    /// Total output bytes observed across both streams.
    pub bytes_read: usize,
    /// Whether any output was truncated.
    pub truncated: bool,
    /// Bounded, redacted stdout snapshot or final stdout.
    pub stdout: String,
    /// Bounded, redacted stderr snapshot or final stderr.
    pub stderr: String,
    /// Terminal shell outcome once `phase == Finished`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub output: Option<ShellOutput>,
}

impl JobView {
    /// Builds a running view from a live [`ShellSnapshot`].
    pub(crate) fn running(
        id: JobId,
        attached: bool,
        detached: bool,
        pid: Option<u32>,
        snap: ShellSnapshot,
    ) -> Self {
        Self {
            job_id: id.to_string(),
            phase: if attached {
                JobPhase::RunningAttached
            } else {
                JobPhase::RunningDetached
            },
            pid,
            detached,
            duration_ms: snap.duration_ms,
            bytes_read: snap.bytes_read,
            truncated: snap.truncated,
            stdout: snap.stdout,
            stderr: snap.stderr,
            output: None,
        }
    }

    /// Builds a terminal view from a settled [`ShellOutput`].
    pub(crate) fn finished(
        id: JobId,
        detached: bool,
        pid: Option<u32>,
        output: ShellOutput,
    ) -> Self {
        Self {
            job_id: id.to_string(),
            phase: JobPhase::Finished,
            pid,
            detached,
            duration_ms: output.duration_ms,
            bytes_read: output.bytes_read,
            truncated: output.truncated,
            stdout: output.stdout.clone(),
            stderr: output.stderr.clone(),
            output: Some(output),
        }
    }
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
        job_id: String,
    },
    /// Job had already finished.
    AlreadyFinished {
        /// Job identifier.
        job_id: String,
    },
}

/// Control request accepted by both `manage_jobs` and RAEP `north.shell.jobs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobAction {
    /// Returns metadata and current status for one job.
    Status {
        /// Target job ID.
        job_id: String,
    },
    /// Returns bounded redacted stdout/stderr captured for one job.
    Output {
        /// Target job ID.
        job_id: String,
    },
    /// Waits up to `timeout_ms` for one job to reach terminal state.
    Wait {
        /// Target job ID.
        job_id: String,
        /// Optional bounded wait duration in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    /// Detaches an attached foreground job so its originating tool call returns
    /// immediately while the process keeps running under `north-shell`.
    Detach {
        /// Target job ID.
        job_id: String,
    },
    /// Signals idempotent termination of one job's process group.
    Cancel {
        /// Target job ID.
        job_id: String,
    },
    /// Lists active and retained jobs up to `limit`.
    List {
        /// Optional upper bound on returned entries.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
}

/// Response returned by `north.shell.jobs` and `manage_jobs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobResponse {
    /// Single job view (status, output, or wait completion).
    Job(JobView),
    /// Outcome of a detach request.
    Detach(DetachOutcome),
    /// Outcome of a cancel request.
    Cancel(CancelOutcome),
    /// Bounded list of active and retained jobs.
    List {
        /// Active and retained job views in newest-first order.
        jobs: Vec<JobView>,
    },
}
