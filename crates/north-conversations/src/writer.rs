//! Waiting policy shared by every blocking store operation.

use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// How long a blocking acquisition may wait, and who may cancel the wait.
///
/// The timeout is measured monotonically by the backend. Cancellation
/// only abandons the wait; it never cancels admitted physical work.
#[derive(Clone, Debug)]
pub struct Wait {
    /// Maximum time to spend waiting for a lock.
    pub timeout: Duration,
    /// Caller-owned cancellation signal for the wait.
    pub cancellation: CancellationToken,
}

impl Wait {
    /// A wait with a fresh, never-cancelled token.
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            cancellation: CancellationToken::new(),
        }
    }

    /// A wait using an existing cancellation token.
    #[must_use]
    pub fn with_cancellation(timeout: Duration, cancellation: CancellationToken) -> Self {
        Self {
            timeout,
            cancellation,
        }
    }
}
