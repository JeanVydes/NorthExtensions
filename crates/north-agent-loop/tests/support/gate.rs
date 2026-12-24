//! A physical blocking worker controlled by the test.
use super::R;
use norte_core::Cancellation;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use tokio::sync::Notify;

/// Signals and release channel for one tool worker.
pub struct Gate {
    /// The blocking worker has started.
    pub started: Notify,
    /// The tool observed cancellation.
    pub cancelled: Notify,
    /// The blocking worker has exited.
    pub finished: Notify,
    revoked: AtomicBool,
    disclosure_revoked: AtomicBool,
    release: mpsc::Sender<()>,
    receiver: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Gate {
    fn new() -> Self {
        let (release, receiver) = mpsc::channel();
        Self {
            started: Notify::new(),
            cancelled: Notify::new(),
            finished: Notify::new(),
            revoked: AtomicBool::new(false),
            disclosure_revoked: AtomicBool::new(false),
            release,
            receiver: Mutex::new(Some(receiver)),
        }
    }

    /// Revokes this provider's grant independently of run cancellation.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
    }

    /// Restores the provider's grant without repeating its effect.
    pub fn restore(&self) {
        self.revoked.store(false, Ordering::SeqCst);
    }

    /// Whether the grant has been revoked.
    pub fn revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }

    /// Revokes only disclosure, leaving execution authorization intact.
    pub fn revoke_disclosure(&self) {
        self.disclosure_revoked.store(true, Ordering::SeqCst);
    }

    /// Whether disclosure has been revoked independently of execution.
    pub fn disclosure_revoked(&self) -> bool {
        self.disclosure_revoked.load(Ordering::SeqCst)
    }

    /// Restores disclosure authorization.
    pub fn restore_disclosure(&self) {
        self.disclosure_revoked.store(false, Ordering::SeqCst);
    }

    /// Retrieves the gate associated with this provider directory.
    ///
    /// # Errors
    /// Returns an error if the registry is poisoned.
    pub fn take(directory: &Path) -> R<Arc<Self>> {
        let mut map = registry().lock().map_err(|_| "gate registry poisoned")?;
        Ok(map
            .entry(directory.to_path_buf())
            .or_insert_with(|| Arc::new(Self::new()))
            .clone())
    }

    /// Releases the worker.
    ///
    /// # Errors
    /// Returns an error if the worker has already exited.
    pub fn release(&self) -> R {
        self.release.send(())?;
        Ok(())
    }

    /// Runs a blocking effect until explicitly released, observing cancellation independently.
    ///
    /// # Errors
    /// Returns an error if the gate or worker fails.
    pub async fn execute(directory: &Path, cancellation: Cancellation) -> R {
        let gate = Self::take(directory)?;
        let receiver = gate
            .receiver
            .lock()
            .map_err(|_| "gate poisoned")?
            .take()
            .ok_or("worker already started")?;
        let worker_gate = Arc::clone(&gate);
        let mut worker = tokio::task::spawn_blocking(move || {
            worker_gate.started.notify_one();
            let _ = receiver.recv();
            worker_gate.finished.notify_one();
        });
        tokio::select! {
            result = &mut worker => result?,
            () = cancellation.cancelled() => {
                gate.cancelled.notify_one();
                worker.await?;
            }
        }
        registry()
            .lock()
            .map_err(|_| "gate registry poisoned")?
            .remove(directory);
        Ok(())
    }
}

fn registry() -> &'static Mutex<BTreeMap<PathBuf, Arc<Gate>>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Gate>>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}
