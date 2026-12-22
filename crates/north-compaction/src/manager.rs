//! `north-agent-loop` [`ContextManager`] adapter backed by [`CompactionEngine`].

use crate::engine::CompactionEngine;
use norte_core::Usage;
use north_agent_loop::{
    ContextManager, ContextManagerError, ContextPrepareRequest, ContextTransition,
};
use north_conversations::{ConversationId, OperationId, SegmentId};
use std::sync::Arc;

/// Thin adapter exposing [`CompactionEngine`] through the neutral
/// [`north_agent_loop::ContextManagerContract`].
pub struct ManagedContext {
    engine: Arc<CompactionEngine>,
}

impl ManagedContext {
    /// Wraps an initialized [`CompactionEngine`].
    #[must_use]
    pub fn new(engine: Arc<CompactionEngine>) -> Self {
        Self { engine }
    }
}

#[async_trait::async_trait]
impl ContextManager for ManagedContext {
    async fn prepare(
        &self,
        request: ContextPrepareRequest,
    ) -> Result<Option<ContextTransition>, ContextManagerError> {
        self.engine
            .evaluate_boundary(request)
            .await
            .map_err(Into::into)
    }

    async fn notify_applied(
        &self,
        conversation: ConversationId,
        operation_id: OperationId,
        successor: SegmentId,
    ) {
        self.engine
            .record_applied(conversation, operation_id, successor);
    }

    async fn notify_rejected(
        &self,
        conversation: ConversationId,
        operation_id: OperationId,
        reason: ContextManagerError,
    ) {
        self.engine
            .record_rejected(conversation, operation_id, &reason);
    }

    fn take_unaccounted_usage(&self, conversation: ConversationId) -> Option<Usage> {
        self.engine.take_unaccounted_usage(conversation)
    }
}
