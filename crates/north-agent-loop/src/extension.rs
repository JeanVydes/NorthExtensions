//! The native Agent Loop extension lifecycle.

use crate::config::load;
use crate::context_manager::ContextManagerContract;
use crate::contract::{AgentLoopContract, ExternalInputContract};
use crate::external::{ScopedAgentLoop, ScopedExternalInput};
use crate::service::{LoopService, Services};
use north_agents::AgentsContract;
use north_conversations::ConversationsContract;
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::OperationContract;
use north_tools::{ToolNotificationContract, ToolProviderContract};
use std::sync::Arc;

/// One initialized Agent Loop provider.
pub(crate) struct AgentLoopExtension {
    service: Option<Arc<LoopService>>,
}

impl AgentLoopExtension {
    /// Constructs an uninitialized extension; performs no I/O.
    pub(crate) fn new() -> Self {
        Self { service: None }
    }
}

#[async_trait::async_trait]
impl Extension for AgentLoopExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let directory = context.directory().root().to_path_buf();
        let config = tokio::task::spawn_blocking(move || load(&directory))
            .await
            .map_err(|_| ExtensionError::message("agent loop configuration task failed"))?
            .map_err(|error| {
                ExtensionError::message(format!("agent loop configuration: {error:?}"))
            })?;
        let operations = context.require::<OperationContract>()?;
        let session_binding = context.require::<north_operation_api::SessionBindingContract>()?;
        let services = Services {
            agents: context.require::<AgentsContract>()?,
            conversations: context.require::<ConversationsContract>()?,
            models: context.require::<ModelCatalogContract>()?,
            inference: context.require::<InferenceContract>()?,
            providers: context.require_all_with_origin::<ToolProviderContract>()?,
            context_manager: context.optional::<ContextManagerContract>()?,
            artifact_access: context.optional::<north_operation_api::ArtifactAccessContract>()?,
        };
        let notification_sources = context.require_all_with_origin::<ToolNotificationContract>()?;
        let service = Arc::new(LoopService::new(services, config.limits, config.authority));
        service.start_notifications(notification_sources);
        // The RAEP operation boundary is authenticated by North as the host
        // principal, so it receives the principal-scoped service directly.
        let source = crate::operation::AgentOperationSource::source(
            Arc::clone(&service),
            session_binding,
        )
        .map_err(|error| ExtensionError::message(format!("agent loop operation: {error}")))?;
        operations
            .contribute(source)
            .map_err(|error| ExtensionError::message(format!("agent loop operation: {error}")))?;

        // Compiled extensions receive consumer-scoped handles bound by North to
        // their authentic ExtensionId and checked against the fail-closed
        // operator `[authority]` policy.
        let loop_inner = Arc::clone(&service.inner);
        context.publish_scoped::<AgentLoopContract, _>(move |consumer| {
            Arc::new(ScopedAgentLoop::new(
                consumer.clone(),
                Arc::clone(&loop_inner),
            ))
        })?;
        let external_inner = Arc::clone(&service.inner);
        context.publish_scoped::<ExternalInputContract, _>(move |consumer| {
            Arc::new(ScopedExternalInput::new(
                consumer.clone(),
                Arc::clone(&external_inner),
            ))
        })?;
        self.service = Some(service);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        if let Some(service) = self.service.take() {
            service.shutdown().await;
        }
        Ok(())
    }
}

/// Fixed conventional factory for this package.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(AgentLoopExtension::new())
}
