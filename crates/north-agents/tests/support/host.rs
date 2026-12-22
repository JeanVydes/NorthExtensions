//! Initialization bridge and published-registry access for functional tests.

#![cfg(feature = "native")]
#![allow(dead_code, reason = "each test binary uses a subset of these helpers")]

use north_agents::AgentRegistry;
use north_extension_api::{
    CompositionAccess, CompositionError, ExtensionContext, ExtensionDirectory, ExtensionError,
    ResolveMode, ResolvedService, ScopedServiceFactory, ServiceId,
};
use std::any::{Any, TypeId};
use std::path::Path;
use std::sync::Arc;

/// Records publication and counts dependency resolutions.
#[derive(Default)]
pub struct Bridge {
    published: Vec<(ServiceId, Arc<dyn Any + Send + Sync>)>,
    resolutions: usize,
}

impl Bridge {
    /// Dependency resolutions attempted during initialization.
    pub fn resolutions(&self) -> usize {
        self.resolutions
    }

    /// Services published so far.
    pub fn published(&self) -> usize {
        self.published.len()
    }

    /// The first published service, downcast to the agent registry.
    pub fn registry(&self) -> Option<Arc<dyn AgentRegistry>> {
        self.published.first().and_then(|(_, value)| {
            value
                .downcast_ref::<Arc<dyn AgentRegistry>>()
                .map(Arc::clone)
        })
    }
}

impl CompositionAccess for Bridge {
    fn publish(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _version: &str,
        value: Arc<dyn Any + Send + Sync>,
    ) -> Result<(), CompositionError> {
        self.published.push((service.clone(), value));
        Ok(())
    }

    fn publish_scoped(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _version: &str,
        _factory: ScopedServiceFactory,
    ) -> Result<(), CompositionError> {
        Err(CompositionError::MissingService(service.clone()))
    }

    fn resolve(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _mode: ResolveMode,
    ) -> Result<Vec<ResolvedService>, CompositionError> {
        self.resolutions = self.resolutions.saturating_add(1);
        Err(CompositionError::MissingService(service.clone()))
    }
}

/// Initializes the real Agents extension against one assigned root.
pub async fn initialize(root: &Path, bridge: &mut Bridge) -> Result<(), ExtensionError> {
    let directory = ExtensionDirectory::new(root.to_path_buf())?;
    let mut context = ExtensionContext::new(directory, bridge);
    north_agents::extension().initialize(&mut context).await
}

/// Initializes Agents at `root` and returns the published registry.
pub async fn registry(root: &Path) -> Result<Arc<dyn AgentRegistry>, String> {
    let mut bridge = Bridge::default();
    match initialize(root, &mut bridge).await {
        Ok(()) => bridge
            .registry()
            .ok_or_else(|| "registry was not published".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}
