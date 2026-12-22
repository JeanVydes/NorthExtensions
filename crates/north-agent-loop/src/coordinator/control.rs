//! Explicit cancellation, pending-input removal, and semantic-equivalence
//! duplicate reconciliation on [`super::Coordinator`].

use super::Coordinator;
use super::types::{InputFingerprint, InputState};
use crate::error::LoopError;
use crate::identity::InputId;
use crate::outcome::ExecutionPhase;
use crate::request::{CancelOutcome, CancelTarget, ReconciliationState, RemovePendingOutcome};
use north_conversations::{ConversationId, MessageProvenance};

impl Coordinator {
    /// Explicit cancellation targeting one execution or the active execution
    /// on a conversation.
    pub(crate) fn cancel(&mut self, target: CancelTarget) -> CancelOutcome {
        let target_id = match target {
            CancelTarget::Execution(id) => id,
            CancelTarget::ActiveConversation(conv) => {
                let Some(active) = self
                    .conversations
                    .get(&conv)
                    .and_then(|s| s.active.as_ref())
                else {
                    return CancelOutcome::NotFound;
                };
                active.id
            }
        };
        let Some(entry) = self.executions.get(&target_id) else {
            return CancelOutcome::NotFound;
        };
        if let Some(termination) = entry.record.termination() {
            return CancelOutcome::AlreadyTerminal {
                execution: target_id,
                termination,
            };
        }
        entry.cancel.cancel();
        CancelOutcome::Signalled {
            execution: target_id,
        }
    }

    /// Removes an unconsumed pending input owned by `owner`.
    pub(crate) fn remove_pending(
        &mut self,
        conversation: ConversationId,
        input_id: InputId,
        owner: &MessageProvenance,
    ) -> RemovePendingOutcome {
        let Some(state) = self.inputs.get(&(conversation, input_id)) else {
            return RemovePendingOutcome::NotFound;
        };
        if state.owner() != owner {
            return RemovePendingOutcome::NotFound;
        }
        if !matches!(state, InputState::Pending { .. }) {
            return RemovePendingOutcome::AlreadyConsumed;
        }
        if let Some(slot) = self.conversations.get_mut(&conversation)
            && let Some(pos) = slot.pending.iter().position(|item| item.input == input_id)
        {
            if slot.pending.get(pos).is_some_and(|item| item.in_flight) {
                return RemovePendingOutcome::AlreadyConsumed;
            }
            if let Some(removed) = slot.pending.remove(pos)
                && let Some(pre) = removed.preallocated
            {
                pre.record.finish(Err(LoopError::Cancelled));
                self.executions.remove(&pre.id);
            }
            self.total_pending = self.total_pending.saturating_sub(1);
            self.inputs.remove(&(conversation, input_id));
            self.prune_conversation(conversation);
            return RemovePendingOutcome::Removed;
        }
        RemovePendingOutcome::AlreadyConsumed
    }

    /// Reconciles an existing `(conversation, input_id)` entry, rejecting
    /// reuse with any semantically conflicting payload, provenance, agent,
    /// identity, or delivery/wake policy.
    pub(crate) fn reconcile(
        &self,
        key: (ConversationId, InputId),
        incoming: InputFingerprint,
    ) -> Result<Option<ReconciliationState>, LoopError> {
        let Some(state) = self.inputs.get(&key) else {
            return Ok(None);
        };
        if state.fingerprint() != incoming {
            return Err(LoopError::InputConflict);
        }
        Ok(Some(match state {
            InputState::Pending { .. } => ReconciliationState::Pending {
                active: self.active_execution(key.0),
            },
            InputState::Active { execution, .. } => {
                let phase = self
                    .executions
                    .get(execution)
                    .map_or(ExecutionPhase::Terminal, |e| e.record.phase());
                ReconciliationState::Active {
                    execution: *execution,
                    phase,
                }
            }
            InputState::Committed {
                execution,
                reference,
                ..
            } => {
                if let Some(entry) = self.executions.get(execution)
                    && entry.active
                {
                    return Ok(Some(ReconciliationState::Active {
                        execution: *execution,
                        phase: entry.record.phase(),
                    }));
                }
                if let Some(reference) = reference {
                    let Some(entry) = self.executions.get(execution) else {
                        return Ok(Some(ReconciliationState::Historical {
                            reference: *reference,
                        }));
                    };
                    if let Some(termination) = entry.record.termination()
                        && entry.record.terminal_outcome().is_none()
                    {
                        return Ok(Some(ReconciliationState::Failed {
                            execution: *execution,
                            termination,
                            reference: *reference,
                        }));
                    }
                }
                let outcome = self
                    .executions
                    .get(execution)
                    .and_then(|e| e.record.terminal_outcome())
                    .map(Box::new);
                ReconciliationState::Committed {
                    reference: *reference,
                    outcome,
                }
            }
        }))
    }
}
