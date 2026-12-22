//! Extension lifecycle wiring for `north.compaction`.

use crate::config::CompactionConfig;
use crate::engine::CompactionEngine;
use crate::manager::ManagedContext;
use crate::operation::CompactionOperationSource;
use north_agent_loop::ContextManagerContract;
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

        let engine = CompactionEngine::new(config, origin, store, models, inference);
        let source = CompactionOperationSource::source(Arc::clone(&engine))
            .map_err(|err| ExtensionError::message(format!("compaction operations: {err}")))?;
        operations
            .contribute(source)
            .map_err(|err| ExtensionError::message(format!("compaction operations: {err}")))?;

        let manager: Arc<dyn north_agent_loop::ContextManager> =
            Arc::new(ManagedContext::new(Arc::clone(&engine)));
        context.publish::<ContextManagerContract>(manager)?;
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
