//! Stub services for `operation::artifacts` unit tests.

use async_trait::async_trait;
use norte_core::{GenerationCapabilities, ModelId, ModelRef, ProviderId, ReasoningRequest};
use north_agents::{AgentDefinition, AgentId, AgentName, AgentRegistry, Instructions};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, OperationId, Wait,
};
use north_conversations_jsonl::storage::jsonl::JsonlStore;
use north_domain::ArtifactId;
use north_inference_api::{
    BindingDescriptor, InferenceError, InferenceRequest, InferenceResult, InferenceService,
    InferenceStream, ModelCatalog, ModelSelection, SelectionError,
};
use north_operation_api::{ArtifactAccess, InvocationView, ResourceRef, RuntimeError};
use north_selection::BindingAlias;
use north_tools::ToolSelection;
use raep_types::{InvocationId, Principal, SessionId, SubjectId};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::limits::AuthorityPolicy;
use crate::service::{LoopService, Services};

pub(super) type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct StubAgents(pub(super) Arc<AgentDefinition>);
impl AgentRegistry for StubAgents {
    fn list(&self) -> Vec<Arc<AgentDefinition>> {
        vec![Arc::clone(&self.0)]
    }
    fn get(&self, id: &AgentId) -> Option<Arc<AgentDefinition>> {
        (&self.0.id == id).then(|| Arc::clone(&self.0))
    }
    fn default_agent(&self) -> Option<Arc<AgentDefinition>> {
        Some(Arc::clone(&self.0))
    }
}

pub(super) struct StubCatalog(pub(super) Vec<BindingDescriptor>);
impl ModelCatalog for StubCatalog {
    fn list(&self) -> Vec<BindingDescriptor> {
        self.0.clone()
    }
    fn resolve(&self, selection: &ModelSelection) -> Result<BindingDescriptor, SelectionError> {
        match selection {
            ModelSelection::Binding(alias) => self
                .0
                .iter()
                .find(|b| &b.alias == alias)
                .cloned()
                .ok_or_else(|| SelectionError::BindingUnavailable(alias.clone())),
            ModelSelection::Model { provider, model } => self
                .0
                .iter()
                .find(|b| &b.model.provider == provider && &b.model.model == model)
                .cloned()
                .ok_or_else(|| SelectionError::ModelUnavailable {
                    provider: provider.clone(),
                    model: model.clone(),
                }),
        }
    }
    fn default_binding(&self) -> Option<BindingDescriptor> {
        self.0.first().cloned()
    }
}

pub(super) struct UnusedInference;
#[async_trait]
impl InferenceService for UnusedInference {
    async fn infer(&self, _: InferenceRequest) -> Result<InferenceResult, InferenceError> {
        Err(InferenceError::execution(std::io::Error::other("unused")))
    }
    async fn infer_stream(&self, _: InferenceRequest) -> Result<InferenceStream, InferenceError> {
        Err(InferenceError::execution(std::io::Error::other("unused")))
    }
}

pub(super) struct MapArtifactAccess {
    pub(super) items: Mutex<BTreeMap<(String, SessionId, ArtifactId), Vec<u8>>>,
}

#[async_trait]
impl ArtifactAccess for MapArtifactAccess {
    async fn read_session_artifact(
        &self,
        principal: &Principal,
        session: &SessionId,
        id: ArtifactId,
    ) -> Result<Option<Vec<u8>>, RuntimeError> {
        Ok(self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(principal.subject.to_string(), session.clone(), id))
            .cloned())
    }
}

pub(super) fn build_service(
    store: Arc<dyn ConversationStore<Writer = north_conversations::ConversationWriter>>,
    access: Option<Arc<dyn ArtifactAccess>>,
    bindings: Vec<BindingDescriptor>,
) -> R<LoopService> {
    let def = AgentDefinition {
        id: AgentId::new("coder")?,
        name: AgentName::new("Coder")?,
        description: None,
        instructions: Instructions::new("help")?,
        model: None,
        generation: norte_core::GenerationParams::default(),
        reasoning: ReasoningRequest::default(),
        tools: ToolSelection::default(),
    };
    let cfg_dir = tempfile::tempdir()?;
    let limits = crate::config::load(cfg_dir.path())
        .map_err(|e| format!("{e:?}"))?
        .limits;
    Ok(LoopService::new(
        Services {
            agents: Arc::new(StubAgents(Arc::new(def))),
            conversations: store,
            models: Arc::new(StubCatalog(bindings)),
            inference: Arc::new(UnusedInference),
            providers: Vec::new(),
            context_manager: None,
            artifact_access: access,
        },
        limits,
        AuthorityPolicy::default(),
    ))
}

pub(super) fn make_binding(alias: &str, caps: GenerationCapabilities) -> R<BindingDescriptor> {
    Ok(BindingDescriptor {
        alias: BindingAlias::new(alias)?,
        model: ModelRef::new(ProviderId::new("acme")?, ModelId::new(alias)?),
        capabilities: caps,
    })
}

pub(super) fn invocation(subject: &str, session: SessionId) -> R<InvocationView> {
    Ok(InvocationView::new(
        Principal {
            subject: SubjectId::new(subject)?,
            tenant: None,
        },
        ResourceRef::Session(session),
        InvocationId::new("inv-1")?,
        [0u8; 32],
    ))
}

pub(super) fn create_conv(store: &JsonlStore, name: &str) -> R<ConversationId> {
    let id = ConversationId::generate();
    let _ = store.create(
        CreateConversation {
            id,
            name: ConversationName::new(name)?,
            operation_id: OperationId::generate(),
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok(id)
}
