//! Consumer-scoped external input handle bound to an authentic `ExtensionId`.

use crate::ExternalInput;
use crate::error::LoopError;
use crate::identity::InputId;
use crate::request::{
    ExternalInputRequest, RemovePendingOutcome, SubmitReceipt, validate_policy,
    validate_user_message,
};
use crate::service::Inner;
use north_conversations::{ConversationId, MessageProvenance};
use north_extension_api::ExtensionId;
use std::sync::Arc;

/// Handle published per consumer via `ExtensionContext::publish_scoped`.
///
/// The authenticated `extension` identity is fixed by the host during
/// composition and cannot be overridden by the caller.
pub(crate) struct ScopedExternalInput {
    extension: ExtensionId,
    inner: Arc<Inner>,
}

impl ScopedExternalInput {
    /// Creates one consumer-scoped handle bound permanently to `extension`.
    pub(crate) fn new(extension: ExtensionId, inner: Arc<Inner>) -> Self {
        Self { extension, inner }
    }
}

#[async_trait::async_trait]
impl ExternalInput for ScopedExternalInput {
    async fn deliver(&self, request: ExternalInputRequest) -> Result<SubmitReceipt, LoopError> {
        validate_user_message(&request.message)?;
        validate_policy(request.delivery, request.wake)?;
        let provenance = MessageProvenance::Extension(self.extension.clone());
        self.inner.admit_input(
            request.conversation,
            request.agent,
            request.input,
            request.operation,
            request.item,
            request.message,
            provenance,
            request.delivery,
            request.wake,
        )
    }

    async fn remove_pending(
        &self,
        conversation: ConversationId,
        input: InputId,
    ) -> Result<RemovePendingOutcome, LoopError> {
        let owner = MessageProvenance::Extension(self.extension.clone());
        self.inner.remove_pending_owned(conversation, input, &owner)
    }
}
