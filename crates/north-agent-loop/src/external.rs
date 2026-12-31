//! Consumer-scoped extension handles bound to host-authenticated `ExtensionId`s
//! and enforced against the fail-closed operator authority policy.
//!
//! Identity (from North's `publish_scoped`), application provenance, and
//! authorization (from `[authority]` in `north.agent-loop`'s `config.toml`) are
//! strictly separated:
//! - An extension cannot impersonate a human user through `AgentLoopContract`
//!   unless explicitly listed in `[authority].interactive_extensions`.
//! - An extension cannot deliver external input to a conversation through
//!   `ExternalInputContract` unless explicitly granted authority for that
//!   conversation in `[[authority.external_inputs]]`.

use crate::error::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::observe::{ObservationPage, ObserveRequest};
use crate::outcome::RunOutcome;
use crate::request::{
    CancelOutcome, CancelTarget, ExternalInputRequest, RemovePendingOutcome, SubmitReceipt,
    SubmitRequest, validate_policy, validate_user_message,
};
use crate::service::{Inner, LoopService};
use crate::{AgentLoop, ExternalInput};
use north_conversations::{ConversationId, MessageProvenance};
use north_extension_api::ExtensionId;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Consumer-scoped [`ExternalInput`] handle published via `publish_scoped`.
///
/// The authenticated `extension` identity is fixed by North during composition
/// and cannot be overridden by the caller.
pub(crate) struct ScopedExternalInput {
    extension: ExtensionId,
    inner: Arc<Inner>,
}

impl ScopedExternalInput {
    /// Creates one consumer-scoped handle bound permanently to `extension`.
    pub(crate) fn new(extension: ExtensionId, inner: Arc<Inner>) -> Self {
        Self { extension, inner }
    }

    fn authorize(&self, conversation: ConversationId) -> Result<(), LoopError> {
        if self
            .inner
            .authority
            .allows_external(&self.extension, conversation)
        {
            Ok(())
        } else {
            Err(LoopError::Unauthorized)
        }
    }
}

#[async_trait::async_trait]
impl ExternalInput for ScopedExternalInput {
    async fn deliver(&self, request: ExternalInputRequest) -> Result<SubmitReceipt, LoopError> {
        self.authorize(request.conversation)?;
        validate_user_message(&request.message)?;
        validate_policy(request.delivery, request.wake)?;
        let provenance = MessageProvenance::Extension {
            extension: self.extension.clone(),
            visibility: north_conversations::ExtensionVisibility::Internal,
        };
        Ok(self
            .inner
            .admit_input(
                request.conversation,
                request.agent,
                None,
                None,
                request.input,
                request.operation,
                request.item,
                request.message,
                provenance,
                request.delivery,
                request.wake,
                false,
                None,
            )
            .await?
            .receipt)
    }

    async fn remove_pending(
        &self,
        conversation: ConversationId,
        input: InputId,
    ) -> Result<RemovePendingOutcome, LoopError> {
        self.authorize(conversation)?;
        let owner = MessageProvenance::Extension {
            extension: self.extension.clone(),
            visibility: north_conversations::ExtensionVisibility::Internal,
        };
        self.inner.remove_pending_owned(conversation, input, &owner)
    }
}

/// Consumer-scoped [`AgentLoop`] handle published via `publish_scoped`.
///
/// Prevents unauthorized extensions from impersonating human users or
/// inspecting/controlling executions through the shared `AgentLoopContract`.
pub(crate) struct ScopedAgentLoop {
    extension: ExtensionId,
    service: LoopService,
}

impl ScopedAgentLoop {
    /// Creates one consumer-scoped handle bound permanently to `extension`.
    pub(crate) fn new(extension: ExtensionId, inner: Arc<Inner>) -> Self {
        Self {
            extension,
            service: LoopService { inner },
        }
    }

    fn authorize(&self) -> Result<(), LoopError> {
        if self
            .service
            .inner
            .authority
            .allows_interactive(&self.extension)
        {
            Ok(())
        } else {
            Err(LoopError::Unauthorized)
        }
    }
}

#[async_trait::async_trait]
impl AgentLoop for ScopedAgentLoop {
    async fn submit(&self, request: SubmitRequest) -> Result<SubmitReceipt, LoopError> {
        self.authorize()?;
        self.service.submit(request).await
    }

    async fn cancel(&self, target: CancelTarget) -> Result<CancelOutcome, LoopError> {
        self.authorize()?;
        self.service.cancel(target).await
    }

    async fn remove_pending(
        &self,
        conversation: ConversationId,
        input: InputId,
    ) -> Result<RemovePendingOutcome, LoopError> {
        self.authorize()?;
        self.service.remove_pending(conversation, input).await
    }

    async fn observe(&self, request: ObserveRequest) -> Result<ObservationPage, LoopError> {
        self.authorize()?;
        self.service.observe(request).await
    }

    async fn active_execution(
        &self,
        conversation: ConversationId,
    ) -> Result<Option<LoopExecutionId>, LoopError> {
        self.authorize()?;
        self.service.active_execution(conversation).await
    }

    async fn await_execution(&self, execution: LoopExecutionId) -> Result<RunOutcome, LoopError> {
        self.authorize()?;
        self.service.await_execution(execution).await
    }

    async fn run(
        &self,
        request: SubmitRequest,
        cancellation: CancellationToken,
    ) -> Result<RunOutcome, LoopError> {
        self.authorize()?;
        self.service.run(request, cancellation).await
    }

    fn dropped_notifications(&self) -> Result<crate::NotificationDropStats, LoopError> {
        self.authorize()?;
        self.service.dropped_notifications()
    }
}
