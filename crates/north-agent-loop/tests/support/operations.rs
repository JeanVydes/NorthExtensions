//! Operation capability fixture.
//!
//! Records every contributed source and admits work directly, without a
//! runtime supervisor, so registration and behavior plumbing can be asserted
//! independently of the daemon.

use north_operation_api::{OperationContributor, OperationError, OperationSource};
use std::sync::{Arc, Mutex};

/// Records contributions for later inspection.
pub struct Operations {
    sources: Mutex<Vec<Arc<dyn OperationSource>>>,
}

impl Default for Operations {
    fn default() -> Self {
        Self {
            sources: Mutex::new(Vec::new()),
        }
    }
}

impl Operations {
    /// An empty capability with direct admission.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every source contributed so far.
    ///
    /// # Errors
    /// Returns a diagnostic when the record is poisoned.
    pub fn sources(&self) -> Result<Vec<Arc<dyn OperationSource>>, OperationError> {
        self.sources
            .lock()
            .map(|sources| sources.clone())
            .map_err(|_| OperationError::Unavailable)
    }
}

impl OperationContributor for Operations {
    fn contribute(&self, source: Arc<dyn OperationSource>) -> Result<(), OperationError> {
        self.sources
            .lock()
            .map_err(|_| OperationError::Unavailable)?
            .push(source);
        Ok(())
    }
}
