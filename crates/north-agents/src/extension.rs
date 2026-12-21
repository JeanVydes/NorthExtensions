//! The native Agents extension lifecycle.

use crate::config::load_registry;
use crate::contract::AgentsContract;
use crate::registry::AgentRegistry;
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use std::sync::Arc;

/// One initialized Agents provider.
pub(crate) struct AgentsExtension {
    registry: Option<Arc<dyn AgentRegistry>>,
}

impl AgentsExtension {
    /// Constructs an uninitialized extension; performs no I/O.
    pub(crate) fn new() -> Self {
        Self { registry: None }
    }
}

#[async_trait::async_trait]
impl Extension for AgentsExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let directory = context.directory().root().to_path_buf();
        let registry = tokio::task::spawn_blocking(move || load_registry(&directory))
            .await
            .map_err(|_| ExtensionError::message("agent initialization task failed"))?
            .map_err(|error| ExtensionError::message(error.to_string()))?;
        context.publish::<AgentsContract>(Arc::clone(&registry))?;
        self.registry = Some(registry);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        self.registry = None;
        Ok(())
    }
}

/// Fixed conventional factory for this package.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(AgentsExtension::new())
}
