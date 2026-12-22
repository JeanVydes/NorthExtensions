//! Resolve a durable item before promising a new execution. Only retained
//! fingerprints can prove the full request policy and original execution.
use super::{
    AgentId, ConversationId, DeliveryPolicy, Inner, InputFingerprint, InputId, ItemId, Message,
    MessageProvenance, OperationId, SubmitReceipt, WakePolicy,
};
use crate::coordinator::AdmittedInput;
use crate::persistence::storage;
use crate::{LoopError, ReconciliationState};
use north_conversations::{MessageRef, Wait};
use std::sync::Arc;

impl Inner {
    async fn prior_submission(
        &self,
        input: &AdmittedInput,
    ) -> Result<Option<ReconciliationState>, LoopError> {
        let conversation_id = input.conversation;
        let item_id = input.item;
        let lookup = {
            let coord = self
                .coordinator
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            if self.shutdown.is_cancelled() {
                return Err(LoopError::ShuttingDown);
            }
            if let Some(existing) =
                coord.reconcile((conversation_id, input.input), input.fingerprint)?
            {
                return Ok(Some(existing));
            }
            let permit = Arc::clone(&self.lookups)
                .try_acquire_owned()
                .map_err(|_| LoopError::Capacity)?;
            let store = Arc::clone(&self.services.conversations);
            let wait = Wait::new(self.limits.timeout);
            self.tasks.spawn_blocking(move || {
                let _permit = permit;
                let Some(head) = store.head(conversation_id, &wait)? else {
                    return Ok(None);
                };
                store.resolve(
                    MessageRef {
                        conversation_id,
                        segment_id: head.segment_id,
                        item_id,
                    },
                    &wait,
                )
            })
        };
        let entry = lookup
            .await
            .map_err(|_| LoopError::OutcomeUnknown)?
            .map_err(storage)?;
        match entry {
            None => Ok(None),
            Some(entry)
                if entry.message == input.message && entry.provenance == input.provenance =>
            {
                Ok(Some(ReconciliationState::Historical {
                    reference: entry.reference,
                }))
            }
            Some(_) => Err(LoopError::InputConflict),
        }
    }
}

impl Inner {
    #[allow(
        clippy::too_many_arguments,
        reason = "admits one fully typed interactive or external input into the coordinator"
    )]
    pub(crate) async fn admit_input(
        self: &Arc<Self>,
        conversation: ConversationId,
        agent: Option<AgentId>,
        input: InputId,
        operation: OperationId,
        item: ItemId,
        message: Message,
        provenance: MessageProvenance,
        delivery: DeliveryPolicy,
        wake: WakePolicy,
        wait_for_execution: bool,
    ) -> Result<SubmitReceipt, LoopError> {
        let (fingerprint, bytes) = InputFingerprint::compute(
            conversation,
            agent.as_ref(),
            operation,
            item,
            &message,
            &provenance,
            delivery,
            wake,
        )?;
        let admitted = AdmittedInput {
            bytes,
            conversation,
            agent,
            input,
            operation,
            item,
            message,
            provenance,
            delivery,
            wake,
            fingerprint,
            in_flight: false,
            preallocated: None,
        };
        let prior = self.prior_submission(&admitted).await?;
        let receipt = {
            let mut coord = self
                .coordinator
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            let (receipt, dispatch) = coord.admit(
                admitted,
                prior,
                wait_for_execution,
                &self.permits,
                &self.shutdown,
                &self.limits,
            )?;
            if let Some(dispatch) = dispatch {
                self.spawn_dispatch(dispatch);
            }
            receipt
        };
        Ok(receipt)
    }
}
