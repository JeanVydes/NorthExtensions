//! RAEP-scoped controls over the existing coordinator records.
use super::{LoopService, OperationAuthority};
use crate::ring::ExecutionRecord;
use crate::{
    CancelOutcome, CancelTarget, InputId, LoopError, LoopExecutionId, RemovePendingOutcome,
    SubmitReceipt, SubmitRequest,
};
use north_conversations::ConversationId;
use std::sync::Arc;

impl LoopService {
    pub(crate) async fn submit_authorized(
        &self,
        request: SubmitRequest,
        authority: OperationAuthority,
    ) -> Result<SubmitReceipt, LoopError> {
        Ok(self
            .admit_user(request, false, Some(authority))
            .await?
            .receipt)
    }

    pub(crate) fn record_authorized(
        &self,
        id: LoopExecutionId,
        authority: &OperationAuthority,
    ) -> Result<Arc<ExecutionRecord>, LoopError> {
        self.inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?
            .authorized_record(id, authority)
            .ok_or(LoopError::ExecutionNotFound)
    }

    pub(crate) fn active_authorized(
        &self,
        conversation: ConversationId,
        authority: &OperationAuthority,
    ) -> Result<Option<LoopExecutionId>, LoopError> {
        let coord = self
            .inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        Ok(coord
            .active_execution(conversation)
            .filter(|id| coord.authorized_record(*id, authority).is_some()))
    }

    pub(crate) fn cancel_authorized(
        &self,
        target: CancelTarget,
        authority: &OperationAuthority,
    ) -> Result<CancelOutcome, LoopError> {
        let mut coord = self
            .inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        let id = match target {
            CancelTarget::Execution(id) => Some(id),
            CancelTarget::ActiveConversation(conversation) => coord.active_execution(conversation),
        };
        let Some(id) = id.filter(|id| coord.authorized_record(*id, authority).is_some()) else {
            return Ok(CancelOutcome::NotFound);
        };
        Ok(coord.cancel(CancelTarget::Execution(id)))
    }

    pub(crate) fn remove_authorized(
        &self,
        conversation: ConversationId,
        input: InputId,
        authority: &OperationAuthority,
    ) -> Result<RemovePendingOutcome, LoopError> {
        let mut coord = self
            .inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        if !coord.authorized_pending(conversation, input, authority) {
            return Ok(RemovePendingOutcome::NotFound);
        }
        Ok(coord.remove_pending(
            conversation,
            input,
            &north_conversations::MessageProvenance::User,
        ))
    }

    pub(crate) fn observe_authorized(
        &self,
        request: crate::ObserveRequest,
        authority: &OperationAuthority,
    ) -> Result<crate::ObservationPage, LoopError> {
        Ok(self
            .record_authorized(request.execution, authority)?
            .read_page(request))
    }

    pub(crate) async fn await_authorized(
        &self,
        id: LoopExecutionId,
        authority: &OperationAuthority,
    ) -> Result<crate::RunOutcome, LoopError> {
        self.record_authorized(id, authority)?.wait().await
    }
}
