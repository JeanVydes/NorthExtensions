//! The native Conversations extension lifecycle.

use crate::config::{initialize_config, read_config};
use crate::operation::ConversationOperationSource;
use crate::service::adapter::StoreAdapter;
use crate::service::contract::ConversationsContract;
use crate::service::writer::ConversationWriter;
use crate::storage::jsonl::JsonlStore;
use crate::store::ConversationStore;
use north_extension_api::{Extension, ExtensionContext, ExtensionError, ServiceContract};
use north_operation_api::OperationContract;
use std::sync::Arc;

struct CreateOperationMarker;
impl ServiceContract for CreateOperationMarker {
    const ID: &'static str = "north.conversations.create";
    const VERSION: &'static str = "0.1.0";
    type Service = ();
}

struct ListOperationMarker;
impl ServiceContract for ListOperationMarker {
    const ID: &'static str = "north.conversations.list";
    const VERSION: &'static str = "0.1.0";
    type Service = ();
}

struct ReadOperationMarker;
impl ServiceContract for ReadOperationMarker {
    const ID: &'static str = "north.conversations.read";
    const VERSION: &'static str = "0.1.0";
    type Service = ();
}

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

fn open_service(directory: &std::path::Path) -> Result<Service, crate::error::StoreError> {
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
        let create =
            ConversationOperationSource::create_source(service.clone()).map_err(|error| {
                ExtensionError::message(format!("conversation operations: {error}"))
            })?;
        operations.contribute(create).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        let list = ConversationOperationSource::list_source(service.clone()).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        operations.contribute(list).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        let read = ConversationOperationSource::read_source(service.clone()).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        operations.contribute(read).map_err(|error| {
            ExtensionError::message(format!("conversation operations: {error}"))
        })?;
        context.publish::<CreateOperationMarker>(Arc::new(()))?;
        context.publish::<ListOperationMarker>(Arc::new(()))?;
        context.publish::<ReadOperationMarker>(Arc::new(()))?;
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
