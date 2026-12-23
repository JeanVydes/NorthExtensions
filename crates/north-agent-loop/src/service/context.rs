//! Per-execution control context separating ordinary cancellation from
//! bounded settlement authority.

use crate::LoopError;
use crate::identity::LoopExecutionId;
use crate::ring::ExecutionRecord;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Aborts its deadline watcher task when dropped.
pub(super) struct Watched(pub(super) JoinHandle<()>);

impl Drop for Watched {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Per-execution control context.
///
/// Separates ordinary execution cancellation (`cancellation`) from bounded
/// settlement authority (`shutdown` + `settlement_timeout`).
pub(crate) struct RunContext {
    pub(crate) execution: LoopExecutionId,
    pub(crate) cancellation: CancellationToken,
    pub(crate) deadline: Instant,
    pub(crate) shutdown: CancellationToken,
    pub(crate) record: Arc<ExecutionRecord>,
    pub(super) _watcher: Watched,
}

impl RunContext {
    /// Classifies why ordinary execution stopped.
    pub(crate) fn stopped(&self) -> LoopError {
        if self.shutdown.is_cancelled() {
            LoopError::ShuttingDown
        } else if Instant::now() >= self.deadline {
            LoopError::DeadlineExceeded
        } else {
            LoopError::Cancelled
        }
    }

    /// Returns `Err` when ordinary execution must stop now.
    pub(crate) fn check(&self) -> Result<(), LoopError> {
        if self.cancellation.is_cancelled() || Instant::now() >= self.deadline {
            Err(self.stopped())
        } else {
            Ok(())
        }
    }

    /// Time left before the absolute run deadline.
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}
