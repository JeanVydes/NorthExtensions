//! The native JSONL Conversations extension lifecycle.

use crate::config::{initialize_config, read_config};
use crate::storage::jsonl::JsonlStore;
use north_conversations::ConversationsContract;
use north_conversations::{
    ConversationOperationSource, ConversationStore, ConversationWriter,
    service::adapter::StoreAdapter,
};
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_operation_api::OperationContract;
use std::sync::Arc;

/// One initialized Conversations provider.
pub(crate) struct ConversationsExtension {
    service: Option<Arc<dyn ConversationStore<Writer = ConversationWriter>>>,
}

impl ConversationsExtension {
    /// Constructs an uninitialized extension; performs no I/O.
    pub(crate) fn new() -> Self {
        Self { service: None }
    }
}

type Service = Arc<dyn ConversationStore<Writer = ConversationWriter>>;

fn open_service(directory: &std::path::Path) -> Result<Service, north_conversations::StoreError> {
    initialize_config(directory)?;
    let config = read_config(directory)?;
    let backend = JsonlStore::open(directory, config.storage)?;
    Ok(Arc::new(StoreAdapter::new(backend)))
}

#[async_trait::async_trait]
impl Extension for ConversationsExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let directory = context.directory().root().to_path_buf();
        let opened = tokio::task::spawn_blocking(move || open_service(&directory))
            .await
            .map_err(|_| ExtensionError::message("conversation initialization task failed"))?;
        let service = opened.map_err(|error| ExtensionError::message(error.to_string()))?;
        context.publish::<ConversationsContract>(service.clone())?;
        let operations = context.require::<OperationContract>()?;
        let source = ConversationOperationSource::standard(service.clone()).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        operations.contribute(source).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        self.service = Some(service);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        self.service = None;
        Ok(())
    }
}

/// Fixed conventional factory for this package.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(ConversationsExtension::new())
}
