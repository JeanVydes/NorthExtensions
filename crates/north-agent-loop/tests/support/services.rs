//! Host-owned services of the functional fixture.

use super::inference::Scripted;
use super::operations::Operations;
use super::{R, agents, models};
use north_agents::{AgentRegistry, AgentsContract};
use north_extension_api::ProvidedServiceRef;
use north_extension_api::{ExtensionId, ServiceContract};
use north_extension_host::{HostError, HostServiceDeclaration, HostServiceSet, HostServiceSource};
use north_inference_api::{
    InferenceContract, InferenceService, ModelCatalog, ModelCatalogContract,
};
use north_operation_api::{OperationContract, OperationContributor};
use north_tools::ToolProviderContract;
use std::collections::BTreeSet;
use std::sync::Arc;

pub(crate) struct HostServices {
    pub(crate) agents: Arc<agents::Registry>,
    pub(crate) models: Arc<models::Catalog>,
    pub(crate) inference: Arc<Scripted>,
    pub(crate) operations: Arc<Operations>,
    pub(crate) missing: BTreeSet<&'static str>,
    pub(crate) declarations: std::collections::BTreeMap<&'static str, HostServiceDeclaration>,
}

impl HostServices {
    fn declared(&self, name: &str) -> bool {
        !self.missing.contains(name)
    }
}

impl HostServiceSource for HostServices {
    fn provided(&self) -> BTreeSet<HostServiceDeclaration> {
        self.declarations
            .iter()
            .filter(|(name, _)| self.declared(name))
            .map(|(_, declaration)| declaration.clone())
            .collect()
    }

    fn services_for(&self, _extension: &ExtensionId) -> Result<HostServiceSet, HostError> {
        let mut set = HostServiceSet::new();
        if self.declared("agents") {
            set.provide::<AgentsContract>(
                Arc::clone(&self.agents) as Arc<dyn north_agents::AgentRegistry>
            )?;
        }
        if self.declared("models") {
            set.provide::<ModelCatalogContract>(
                Arc::clone(&self.models) as Arc<dyn north_inference_api::ModelCatalog>
            )?;
        }
        if self.declared("inference") {
            set.provide::<InferenceContract>(
                Arc::clone(&self.inference) as Arc<dyn north_inference_api::InferenceService>
            )?;
        }
        if self.declared("operations") {
            set.provide::<OperationContract>(
                Arc::clone(&self.operations) as Arc<dyn north_operation_api::OperationContributor>
            )?;
        }
        Ok(set)
    }
}
