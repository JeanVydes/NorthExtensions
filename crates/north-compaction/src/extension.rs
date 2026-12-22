//! Extension lifecycle wiring for `north.compaction`.

use crate::config::CompactionConfig;
use crate::engine::CompactionEngine;
use crate::manager::ManagedContext;
use crate::operation::CompactionOperationSource;
use north_agent_loop::{
    ContextManager, ContextManagerContract, ContextManagerError, ContextPrepareRequest,
    ContextTransition,
};
use north_conversations::ConversationsContract;
use north_extension_api::{
    Extension, ExtensionContext, ExtensionError, ExtensionId, ServiceContract,
};
use north_inference_api::{InferenceContract, ModelCatalogContract};
use north_operation_api::OperationContract;
use std::sync::Arc;

struct CompactOpMarker;
impl ServiceContract for CompactOpMarker {
    const ID: &'static str = "north.compaction.compact";
    const VERSION: &'static str = "0.1.0";
    type Service = ();
}

struct StatusOpMarker;
impl ServiceContract for StatusOpMarker {
    const ID: &'static str = "north.compaction.status";
    const VERSION: &'static str = "0.1.0";
    type Service = ();
}

struct DeniedContext;

#[async_trait::async_trait]
impl ContextManager for DeniedContext {
    async fn prepare(
        &self,
        _request: ContextPrepareRequest,
    ) -> Result<Option<ContextTransition>, ContextManagerError> {
        Err(ContextManagerError::AuthorityDenied)
    }
}

/// Official optional context-management and compaction extension.
pub struct CompactionExtension {
    engine: Option<Arc<CompactionEngine>>,
}

impl CompactionExtension {
    /// Constructs an uninitialized extension; performs no I/O.
    #[must_use]
    pub fn new() -> Self {
        Self { engine: None }
    }
}

impl Default for CompactionExtension {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Extension for CompactionExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let dir = context.directory().root().to_path_buf();
        let config = tokio::task::spawn_blocking(move || CompactionConfig::load_dir(&dir))
            .await
            .map_err(|_| ExtensionError::message("compaction config task failed"))?
            .map_err(|err| ExtensionError::message(err.to_string()))?;
        let origin = ExtensionId::new("north.compaction")
            .map_err(|_| ExtensionError::message("invalid compaction extension id"))?;
        let store = context.require::<ConversationsContract>()?;
        let models = context.require::<ModelCatalogContract>()?;
        let inference = context.require::<InferenceContract>()?;
        let operations = context.require::<OperationContract>()?;

        let authority = config.authority.clone();
        let engine = CompactionEngine::new(config, origin, store, models, inference);
        let compact = CompactionOperationSource::compact_source(Arc::clone(&engine))
            .map_err(|err| ExtensionError::message(format!("compaction operations: {err}")))?;
        let status = CompactionOperationSource::status_source(Arc::clone(&engine))
            .map_err(|err| ExtensionError::message(format!("compaction operations: {err}")))?;
        operations
            .contribute(compact)
            .map_err(|err| ExtensionError::message(format!("compaction operations: {err}")))?;
        operations
            .contribute(status)
            .map_err(|err| ExtensionError::message(format!("compaction operations: {err}")))?;

        // Bind ContextManagerContract strictly to authorized consumers
        // (default: `north.agent-loop` only) via `publish_scoped` (P1 #2).
        let scoped_engine = Arc::clone(&engine);
        context.publish_scoped::<ContextManagerContract, _>(move |consumer| {
            if authority.allows_consumer(consumer) {
                Arc::new(ManagedContext::new(Arc::clone(&scoped_engine)))
            } else {
                Arc::new(DeniedContext)
            }
        })?;
        context.publish::<CompactOpMarker>(Arc::new(()))?;
        context.publish::<StatusOpMarker>(Arc::new(()))?;
        self.engine = Some(engine);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        if let Some(engine) = self.engine.take() {
            engine.shutdown().await;
        }
        Ok(())
    }
}

/// Fixed conventional factory for this package.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(CompactionExtension::new())
}
