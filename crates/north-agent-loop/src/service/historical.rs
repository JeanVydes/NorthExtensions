//! Resolve a durable item before promising a new execution. Only retained
//! fingerprints can prove the full request policy and original execution.
use super::{
    AgentId, ConversationId, DeliveryPolicy, Inner, InputFingerprint, InputId, ItemId, Message,
    MessageProvenance, OperationAuthority, OperationId, WakePolicy,
};
use crate::coordinator::{AdmittedInput, AdmittedReceipt};
use crate::persistence::storage;
use crate::{LoopError, ReconciliationState};
use north_conversations::{MessageRef, Wait};
use std::sync::Arc;

/// Maximum bounded re-checks when concurrent terminal-input evictions advance
/// `history_epoch` during an out-of-lock historical store lookup.
const MAX_RECONCILE_ATTEMPTS: usize = 8;

enum PriorLookup {
    InMemory(ReconciliationState),
    Store {
        state: Option<ReconciliationState>,
        epoch: u64,
    },
}

impl Inner {
    async fn prior_submission(&self, input: &AdmittedInput) -> Result<PriorLookup, LoopError> {
        let conversation_id = input.conversation;
        let item_id = input.item;
        let (epoch, lookup) = {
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
                return Ok(PriorLookup::InMemory(existing));
            }
            let epoch = coord.history_epoch();
            let permit = Arc::clone(&self.lookups)
                .try_acquire_owned()
                .map_err(|_| LoopError::Capacity)?;
            let store = Arc::clone(&self.services.conversations);
            let wait = Wait::new(self.limits.timeout);
            let task = self.tasks.spawn_blocking(move || {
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
            });
            (epoch, task)
        };
        let entry = lookup
            .await
            .map_err(|_| LoopError::OutcomeUnknown)?
            .map_err(storage)?;
        let state = match entry {
            None => None,
            Some(entry)
                if entry.message == input.message && entry.provenance == input.provenance =>
            {
                Some(ReconciliationState::Historical {
                    reference: entry.reference,
                })
            }
            Some(_) => return Err(LoopError::InputConflict),
        };
        Ok(PriorLookup::Store { state, epoch })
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
        authority: Option<OperationAuthority>,
    ) -> Result<AdmittedReceipt, LoopError> {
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
        let fingerprint = authority
            .as_ref()
            .map_or(fingerprint, |scope| scope.bind(fingerprint));
        let admitted = AdmittedInput {
            authority,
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
        for _ in 0..MAX_RECONCILE_ATTEMPTS {
            let (prior, looked_up_epoch) = match self.prior_submission(&admitted).await? {
                PriorLookup::InMemory(state) => (Some(state), None),
                PriorLookup::Store { state, epoch } => (state, Some(epoch)),
            };
            let mut coord = self
                .coordinator
                .lock()
                .map_err(|_| LoopError::OutcomeUnknown)?;
            if prior.is_none()
                && let Some(epoch) = looked_up_epoch
                && coord.history_epoch() != epoch
            {
                // A committed input was evicted during the store lookup, so a
                // negative lookup cannot prove absence; re-check before admitting.
                continue;
            }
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
            return Ok(receipt);
        }
        Err(LoopError::OutcomeUnknown)
    }
}
