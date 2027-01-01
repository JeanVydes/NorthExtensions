//! Supervised native shell job extension for North.
//!
//! Every shell invocation is always a job with a stable [`JobId`] owned by
//! this extension's supervised `TaskTracker`. Attached jobs may be hot-detached
//! without interrupting the running process and survive the originating turn
//! until explicit cancellation, timeout, or extension shutdown. There is no
//! sandbox: commands execute under the host OS permissions.

mod action;
mod bridge;
mod config;
pub mod contract;
mod jobs;
mod operation;
mod tools;

pub use crate::contract::{
    CancelOutcome, DetachOutcome, JobControl, JobId, JobPhase, JobQuery, JobResponse, JobSummary,
    JobView, ShellError, TerminalInput,
};
pub use action::JobAction;

use jobs::JobRegistry;
use norte_tools::ShellTool;
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_operation_api::OperationContract;
use north_tools::{ToolNotificationContract, ToolProviderContract};
use std::sync::Arc;

struct ShellExtension {
    registry: Option<Arc<JobRegistry>>,
}

#[async_trait::async_trait]
impl Extension for ShellExtension {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let config = config::load(context.directory().root()).await?;
        let operations = context.require::<OperationContract>()?;
        let tool = ShellTool::new().with_limits(config.limits);
        let registry = Arc::new(JobRegistry::new(tool, config));
        let query = operation::query_source(Arc::clone(&registry))
            .map_err(|err| ExtensionError::message(format!("shell query operation: {err}")))?;
        operations
            .contribute(query)
            .map_err(|err| ExtensionError::message(format!("shell query operation: {err}")))?;
        let jobs = operation::jobs_source(Arc::clone(&registry))
            .map_err(|err| ExtensionError::message(format!("shell jobs operation: {err}")))?;
        operations
            .contribute(jobs)
            .map_err(|err| ExtensionError::message(format!("shell jobs operation: {err}")))?;
        let jobs_provider: Arc<dyn north_operation_api::jobs::JobsProvider> =
            Arc::clone(&registry) as Arc<dyn north_operation_api::jobs::JobsProvider>;
        north_operation_api::jobs::contribute_jobs(operations.as_ref(), jobs_provider)
            .map_err(|err| ExtensionError::message(format!("jobs capability: {err}")))?;
        let provider = tools::ShellProvider::new(Arc::clone(&registry))
            .map_err(|err| ExtensionError::message(format!("shell tool provider: {err}")))?;
        context.publish::<ToolProviderContract>(Arc::new(provider))?;
        context.publish::<ToolNotificationContract>(Arc::new(jobs::NotificationHandle(
            Arc::clone(&registry),
        )))?;
        self.registry = Some(registry);
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        if let Some(registry) = self.registry.take() {
            registry.shutdown().await;
        }
        Ok(())
    }
}

/// Constructs the native Shell extension without performing I/O.
#[must_use]
pub fn extension() -> Box<dyn Extension> {
    Box::new(ShellExtension { registry: None })
}
