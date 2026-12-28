//! Host-owned services of the functional fixture.

use super::inference::Scripted;
use super::operations::Operations;
use super::{agents, models};
use north_agents::AgentsContract;
use north_extension_api::ExtensionId;
use north_extension_host::{HostError, HostServiceDeclaration, HostServiceSet, HostServiceSource};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::{OperationContract, SessionBinding, SessionBindingContract};
use std::collections::BTreeSet;
use std::sync::Arc;

pub(crate) struct HostServices {
    pub(crate) agents: Arc<agents::Registry>,
    pub(crate) models: Arc<models::Catalog>,
    pub(crate) inference: Arc<Scripted>,
    pub(crate) operations: Arc<Operations>,
    pub(crate) conversations: Option<
        Arc<
            dyn north_conversations::ConversationStore<
                    Writer = north_conversations::ConversationWriter,
                >,
        >,
    >,
    pub(crate) missing: BTreeSet<&'static str>,
    pub(crate) declarations: std::collections::BTreeMap<&'static str, HostServiceDeclaration>,
}

impl HostServices {
    fn declared(&self, name: &str) -> bool {
        !self.missing.contains(name)
    }
}

struct NoSessionBinding;
#[async_trait::async_trait]
impl SessionBinding for NoSessionBinding {
    async fn session_agent_policy(
        &self,
        _principal: &raep_types::Principal,
        _session: &raep_types::SessionId,
    ) -> Result<Option<north_operation_api::SessionAgentPolicy>, north_operation_api::RuntimeError>
    {
        Ok(None)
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
        if let Some(store) = &self.conversations {
            set.provide::<north_conversations::ConversationsContract>(Arc::clone(store))?;
        }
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
        if self.declared("session_binding") {
            set.provide::<SessionBindingContract>(Arc::new(NoSessionBinding))?;
        }
        Ok(set)
    }
}
