//! Scope checks over the coordinator's existing execution and pending records.
use super::Coordinator;
use crate::coordinator::AdmittedInput;
use crate::error::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::ring::ExecutionRecord;
use crate::service::OperationAuthority;
use north_conversations::ConversationId;
use std::sync::Arc;

impl Coordinator {
    pub(super) fn check_authority(&self, input: &AdmittedInput) -> Result<(), LoopError> {
        if let Some(authority) = &input.authority {
            if let Some(active) = self.active_execution(input.conversation)
                && self.authorized_record(active, authority).is_none()
            {
                return Err(LoopError::Unauthorized);
            }
            if self
                .conversations
                .get(&input.conversation)
                .is_some_and(|slot| {
                    slot.pending.iter().any(|pending| {
                        !pending
                            .authority
                            .as_ref()
                            .is_some_and(|owner| owner.permits(authority))
                    })
                })
            {
                return Err(LoopError::Unauthorized);
            }
        }
        Ok(())
    }

    pub(crate) fn authorized_record(
        &self,
        id: LoopExecutionId,
        authority: &OperationAuthority,
    ) -> Option<Arc<ExecutionRecord>> {
        self.execution_record(id).filter(|record| {
            record
                .authority
                .as_ref()
                .is_some_and(|owner| owner.permits(authority))
        })
    }

    pub(crate) fn authorized_pending(
        &self,
        conversation: ConversationId,
        input: InputId,
        authority: &OperationAuthority,
    ) -> bool {
        self.conversations.get(&conversation).is_some_and(|slot| {
            slot.pending.iter().any(|item| {
                item.input == input
                    && item
                        .authority
                        .as_ref()
                        .is_some_and(|owner| owner.permits(authority))
            })
        })
    }
}
