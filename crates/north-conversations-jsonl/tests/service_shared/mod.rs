//! Shared bridge and helpers for the injected-service acceptance tests.
#![allow(
    dead_code,
    reason = "each test binary uses a subset of the shared helpers"
)]

use north_conversations::{ConversationStore, ConversationWriter, ConversationsContract};
use north_extension_api::ServiceContract;
use north_extension_api::{
    CompositionAccess, CompositionError, Extension, ExtensionContext, ExtensionDirectory,
    ResolveMode, ResolvedService, ScopedServiceFactory, ServiceId, ServiceOrigin,
};
use north_operation_api::{
    OperationContract, OperationContributor, OperationError, OperationSource,
};
use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

pub type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub type Erased = Arc<dyn Any + Send + Sync>;
pub type Service = Arc<dyn ConversationStore<Writer = ConversationWriter>>;

pub struct Bridge {
    published: BTreeMap<ServiceId, Vec<Erased>>,
}

struct AcceptOperations;
impl OperationContributor for AcceptOperations {
    fn contribute(&self, _source: Arc<dyn OperationSource>) -> Result<(), OperationError> {
        Ok(())
    }
}

impl Default for Bridge {
    fn default() -> Self {
        let mut published: BTreeMap<ServiceId, Vec<Erased>> = BTreeMap::new();
        let service: Arc<dyn OperationContributor> = Arc::new(AcceptOperations);
        if let Ok(id) = ServiceId::from_str(OperationContract::ID) {
            published.insert(id, vec![Arc::new(service)]);
        }
        Self { published }
    }
}

impl CompositionAccess for Bridge {
    fn publish(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _version: &str,
        value: Erased,
    ) -> Result<(), CompositionError> {
        self.published
            .entry(service.clone())
            .or_default()
            .push(value);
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
        mode: ResolveMode,
    ) -> Result<Vec<ResolvedService>, CompositionError> {
        let values: Vec<ResolvedService> = self
            .published
            .get(service)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|value| ResolvedService::new(ServiceOrigin::Host, value))
            .collect();
        match mode {
            ResolveMode::Single => {
                if values.len() == 1 {
                    Ok(values)
                } else {
                    Err(CompositionError::MissingService(service.clone()))
                }
            }
            ResolveMode::Optional => Ok(values.into_iter().take(1).collect()),
            ResolveMode::All => Ok(values),
        }
    }
}

pub fn wait() -> north_conversations::Wait {
    north_conversations::Wait::new(Duration::from_secs(30))
}

pub fn directory(path: &Path) -> Check<ExtensionDirectory> {
    Ok(ExtensionDirectory::new(path.to_path_buf())?)
}

pub async fn initialize(bridge: &mut Bridge, path: &Path) -> Check<Box<dyn Extension>> {
    let mut extension = north_conversations_jsonl::extension();
    let mut context = ExtensionContext::new(directory(path)?, bridge);
    extension.initialize(&mut context).await?;
    Ok(extension)
}

pub fn require(bridge: &mut Bridge, path: &Path) -> Check<Service> {
    let mut context = ExtensionContext::new(directory(path)?, bridge);
    Ok(context.require::<ConversationsContract>()?)
}

pub fn message(text: &str) -> north_conversations::NewMessage {
    north_conversations::NewMessage {
        evidence: north_conversations::MessageEvidence::default(),
        id: north_conversations::ItemId::generate(),
        message: norte_core::Message::user(text),
        provenance: north_conversations::MessageProvenance::User,
    }
}

pub fn name(text: &str) -> Check<north_conversations::ConversationName> {
    Ok(north_conversations::ConversationName::new(text)?)
}

pub fn page(limit: usize) -> Check<north_conversations::PageLimit> {
    Ok(north_conversations::PageLimit::new(limit)?)
}
