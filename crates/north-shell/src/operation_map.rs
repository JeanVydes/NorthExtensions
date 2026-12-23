//! Pure mappings between RAEP operation DTOs/errors and `north-shell` types.

use crate::action::JobAction;
use north_operation_api::RuntimeError;
use north_shell_contract::ShellError;
use north_shell_contract::{JobControl, JobQuery};

pub(super) fn map_query(input: &JobQuery) -> JobAction {
    match *input {
        JobQuery::Status { job_id } => JobAction::Status { job_id },
        JobQuery::Output { job_id } => JobAction::Output { job_id },
        JobQuery::Read {
            job_id,
            cursor,
            max_bytes,
            view,
        } => JobAction::Read {
            job_id,
            cursor,
            max_bytes,
            view,
        },
        JobQuery::List { limit } => JobAction::List { limit },
    }
}

pub(super) fn map_control(input: JobControl) -> JobAction {
    match input {
        JobControl::WaitOutput {
            job_id,
            cursor,
            timeout_ms,
        } => JobAction::WaitOutput {
            job_id,
            cursor,
            timeout_ms,
        },
        JobControl::Write { job_id, payload } => JobAction::Write { job_id, payload },
        JobControl::SendKey { job_id, key } => JobAction::SendKey { job_id, key },
        JobControl::Interrupt { job_id } => JobAction::Interrupt { job_id },
        JobControl::Resize { job_id, size } => JobAction::Resize { job_id, size },
        JobControl::Wait { job_id, timeout_ms } => JobAction::Wait { job_id, timeout_ms },
        JobControl::Detach { job_id } => JobAction::Detach { job_id },
        JobControl::Cancel { job_id } => JobAction::Cancel { job_id },
    }
}

pub(super) fn map_error(error: &ShellError) -> RuntimeError {
    match error {
        ShellError::InvalidJobId => RuntimeError::InvalidIdentifier,
        ShellError::NotFound => RuntimeError::NotFound,
        ShellError::Capacity => RuntimeError::Conflict {
            reason: "capacity".to_owned(),
        },
        ShellError::NotPty => RuntimeError::Conflict {
            reason: "not_pty".to_owned(),
        },
        ShellError::Closed => RuntimeError::Conflict {
            reason: "closed".to_owned(),
        },
        ShellError::BackgroundDisabled => RuntimeError::Denied {
            reason: "background_disabled".to_owned(),
        },
        ShellError::PtyDisabled => RuntimeError::Denied {
            reason: "pty_disabled".to_owned(),
        },
        ShellError::WriteTooLarge { .. } | ShellError::ShuttingDown | ShellError::Internal => {
            RuntimeError::Failed {
                message: error.to_string(),
                retryable: false,
            }
        }
        ShellError::Backpressure | ShellError::TimedOut | ShellError::Cancelled => {
            RuntimeError::Failed {
                message: error.to_string(),
                retryable: true,
            }
        }
    }
}
