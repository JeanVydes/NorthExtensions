//! OS file locks: one logical writer lock and one commit lock per
//! conversation, in stable files outside deletable conversation folders.
//!
//! Each acquisition opens its own descriptor and uses `flock` through the
//! standard library. Dropping the owning file releases the lock; the OS
//! also releases it when a process exits. Lock files are never deleted.

use crate::storage::jsonl::filesystem::{backend, open_lock_file};
use north_conversations::{ConversationId, StorageOperation, StoreError, Wait};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Identity token proving a writer belongs to one backend instance.
#[derive(Debug)]
pub(crate) struct StoreToken;

/// Logical writer ownership. Non-clonable; dropping it releases the lock.
#[derive(Debug)]
pub struct JsonlWriter {
    pub(crate) token: Arc<StoreToken>,
    pub(crate) conversation: ConversationId,
    // Held only for the OS lock; never exposed or cloned.
    _lock: File,
}

impl JsonlWriter {
    pub(crate) fn new(token: Arc<StoreToken>, conversation: ConversationId, lock: File) -> Self {
        Self {
            token,
            conversation,
            _lock: lock,
        }
    }

    /// Conversation this writer is authorized for.
    #[must_use]
    pub fn conversation(&self) -> ConversationId {
        self.conversation
    }
}

/// Handle of a held commit lock; dropping releases it.
#[derive(Debug)]
pub(crate) struct CommitGuard {
    _lock: File,
}

/// Acquires an OS exclusive lock on `path`, waiting as directed.
///
/// Contention is normal and never an immediate failure: the wait polls
/// with a bounded sleep, observing cancellation and a monotonic deadline.
pub(crate) fn acquire(path: &Path, wait: &Wait) -> Result<File, StoreError> {
    let file = open_lock_file(path)?;
    let deadline = Instant::now().checked_add(wait.timeout);
    loop {
        if wait.cancellation.is_cancelled() {
            return Err(StoreError::Cancelled);
        }
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                if let Some(deadline) = deadline
                    && Instant::now() >= deadline
                {
                    return Err(StoreError::TimedOut);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(backend(StorageOperation::Lock, error));
            }
        }
    }
}

/// Acquires a commit lock.
pub(crate) fn acquire_commit(path: &Path, wait: &Wait) -> Result<CommitGuard, StoreError> {
    Ok(CommitGuard {
        _lock: acquire(path, wait)?,
    })
}

/// Acquires both commit locks of a fork in `ConversationId` order.
pub(crate) fn acquire_commit_pair(
    first_path: &Path,
    second_path: &Path,
    first: ConversationId,
    second: ConversationId,
    wait: &Wait,
) -> Result<(CommitGuard, Option<CommitGuard>), StoreError> {
    if first == second {
        return Ok((acquire_commit(first_path, wait)?, None));
    }
    let (earlier_path, later_path) = if first < second {
        (first_path, second_path)
    } else {
        (second_path, first_path)
    };
    let earlier = acquire_commit(earlier_path, wait)?;
    let later = acquire_commit(later_path, wait)?;
    Ok((earlier, Some(later)))
}
