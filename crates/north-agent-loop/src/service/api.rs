//! Public [`AgentLoop`] trait implementation on [`super::LoopService`].

use super::{Inner, LoopService, OperationAuthority};
use crate::coordinator::AdmittedReceipt;
use crate::identity::{InputId, LoopExecutionId};
use crate::observe::{ObservationPage, ObserveRequest};
use crate::outcome::RunOutcome;
use crate::request::{
    CancelOutcome, CancelTarget, ReconciliationState, RemovePendingOutcome, SubmitDisposition,
    SubmitReceipt, SubmitRequest, validate_policy, validate_user_message,
};
use crate::{AgentLoop, LoopError};
use north_conversations::{ConversationId, MessageProvenance};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[async_trait::async_trait]
impl AgentLoop for LoopService {
    async fn submit(&self, request: SubmitRequest) -> Result<SubmitReceipt, LoopError> {
        Ok(self.admit_user(request, false, None).await?.receipt)
    }

    async fn cancel(&self, target: CancelTarget) -> Result<CancelOutcome, LoopError> {
        let mut coord = self
            .inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        Ok(coord.cancel(target))
    }

    async fn remove_pending(
        &self,
        conversation: ConversationId,
        input: InputId,
    ) -> Result<RemovePendingOutcome, LoopError> {
        self.inner
            .remove_pending_owned(conversation, input, &MessageProvenance::User)
    }

    async fn observe(&self, request: ObserveRequest) -> Result<ObservationPage, LoopError> {
        let record = {
            let coord = self
                .inner
                .coordinator
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            coord.execution_record(request.execution)
        }
        .ok_or(LoopError::ExecutionNotFound)?;
        Ok(record.read_page(request))
    }

    async fn active_execution(
        &self,
        conversation: ConversationId,
    ) -> Result<Option<LoopExecutionId>, LoopError> {
        let coord = self
            .inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        Ok(coord.active_execution(conversation))
    }

    fn dropped_notifications(&self) -> Result<crate::NotificationDropStats, LoopError> {
        Ok(self.inner.dropped_notifications())
    }

    async fn await_execution(&self, execution: LoopExecutionId) -> Result<RunOutcome, LoopError> {
        let record = {
            let coord = self
                .inner
                .coordinator
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            coord.execution_record(execution)
        }
        .ok_or(LoopError::ExecutionNotFound)?;
        record.wait().await
    }

    async fn run(
        &self,
        request: SubmitRequest,
        cancellation: CancellationToken,
    ) -> Result<RunOutcome, LoopError> {
        self.run_authorized(request, cancellation, None).await
    }
}

struct CancelOnDrop {
    inner: Arc<Inner>,
    execution: LoopExecutionId,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut coord) = self.inner.coordinator.lock()
        {
            let _ = coord.cancel(CancelTarget::Execution(self.execution));
        }
    }
}

impl LoopService {
    pub(crate) async fn run_authorized(
        &self,
        request: SubmitRequest,
        cancellation: CancellationToken,
        authority: Option<OperationAuthority>,
    ) -> Result<RunOutcome, LoopError> {
        let admitted = tokio::select! {
            biased;
            ()=cancellation.cancelled()=>return Err(LoopError::Cancelled),
            admitted=self.admit_user(request,true, authority)=>admitted?,
        };
        let receipt = admitted.receipt;
        let owner = matches!(
            receipt.disposition,
            SubmitDisposition::Started { .. } | SubmitDisposition::Interrupting { .. }
        );
        let execution = match receipt.disposition {
            SubmitDisposition::Started { execution }
            | SubmitDisposition::Interrupting {
                replacement: execution,
                ..
            }
            | SubmitDisposition::Duplicate(
                ReconciliationState::Failed { execution, .. }
                | ReconciliationState::Active { execution, .. },
            ) => execution,
            SubmitDisposition::Duplicate(ReconciliationState::Committed {
                outcome: Some(outcome),
                ..
            }) => return Ok(*outcome),
            SubmitDisposition::Duplicate(
                ReconciliationState::Historical { .. }
                | ReconciliationState::Committed { outcome: None, .. },
            ) => return Err(LoopError::AlreadySubmitted),
            SubmitDisposition::Steered { active } => active,
            SubmitDisposition::Queued { .. }
            | SubmitDisposition::Duplicate(ReconciliationState::Pending { .. }) => {
                return Err(LoopError::Capacity);
            }
        };
        // Use the record transferred atomically during admission so eviction
        // between admission and waiting can never lose a caller's own outcome.
        let record = admitted.record.ok_or(LoopError::ExecutionNotFound)?;
        if !owner {
            return tokio::select! {
                result = record.wait() => result,
                () = cancellation.cancelled() => Err(LoopError::Cancelled),
            };
        }
        let mut cancel_on_drop = CancelOnDrop {
            inner: Arc::clone(&self.inner),
            execution,
            armed: true,
        };
        let result = tokio::select! {
            biased;
            outcome = record.wait() => outcome,
            () = cancellation.cancelled() => {
                let _ = self.cancel(CancelTarget::Execution(execution)).await;
                record.wait().await
            }
        };
        cancel_on_drop.armed = false;
        result
    }
}

impl LoopService {
    pub(super) async fn admit_user(
        &self,
        request: SubmitRequest,
        wait_for_execution: bool,
        authority: Option<OperationAuthority>,
    ) -> Result<AdmittedReceipt, LoopError> {
        validate_user_message(&request.message)?;
        validate_policy(request.delivery, request.wake)?;
        crate::execution::prevalidate_override(
            self,
            request.agent.as_ref(),
            request.model_override.as_ref(),
            request.reasoning_override,
        )?;
        self.inner
            .admit_input(
                request.conversation,
                request.agent,
                request.model_override,
                request.reasoning_override,
                request.input,
                request.operation,
                request.item,
                request.message,
                MessageProvenance::User,
                request.delivery,
                request.wake,
                wait_for_execution,
                authority,
            )
            .await
    }
}
