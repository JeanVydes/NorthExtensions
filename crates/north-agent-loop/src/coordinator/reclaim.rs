//! Bounded terminal reclamation, retention eviction, and shutdown draining
//! for [`super::Coordinator`].

use super::Coordinator;
use super::types::{ExecutionEntry, InputState};
use crate::error::LoopError;
use crate::identity::LoopExecutionId;
use crate::limits::LoopLimits;
use crate::ring::ExecutionRecord;
use north_conversations::ConversationId;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

impl Coordinator {
    /// Transitions the coordinator into shutdown, cancelling active runs and
    /// failing any queued preallocated replacements cleanly.
    pub(crate) fn begin_shutdown(&mut self) {
        self.shutting_down = true;
        self.waiting_conversations.clear();
        for slot in self.conversations.values_mut() {
            if let Some(active) = &slot.active {
                active.cancel.cancel();
            }
            while let Some(pending) = slot.pending.pop_front() {
                self.total_pending = self.total_pending.saturating_sub(1);
                self.inputs.remove(&(pending.conversation, pending.input));
                if let Some(pre) = pending.preallocated {
                    pre.record.finish(Err(LoopError::ShuttingDown));
                }
            }
        }
    }

    pub(super) fn insert_execution(
        &mut self,
        id: LoopExecutionId,
        cancel: CancellationToken,
        record: Arc<ExecutionRecord>,
        active: bool,
    ) {
        self.executions.insert(
            id,
            ExecutionEntry {
                cancel,
                record,
                active,
            },
        );
    }

    pub(super) fn evict_terminal_inputs(&mut self, limits: &LoopLimits) {
        let max_inputs = limits.max_retained_executions.get().saturating_mul(4);
        while self.terminal_input_order.len() > max_inputs {
            let Some(index) =
                self.terminal_input_order
                    .iter()
                    .position(|key| match self.inputs.get(key) {
                        Some(InputState::Committed { execution, .. }) => {
                            !self.executions.contains_key(execution)
                        }
                        _ => true,
                    })
            else {
                break;
            };
            let Some(oldest) = self.terminal_input_order.remove(index) else {
                break;
            };
            if matches!(self.inputs.get(&oldest), Some(InputState::Committed { .. })) {
                self.inputs.remove(&oldest);
                self.history_epoch = self.history_epoch.wrapping_add(1);
            }
        }
    }

    pub(super) fn prune_conversation(&mut self, conv: ConversationId) {
        if self
            .conversations
            .get(&conv)
            .is_some_and(|slot| slot.active.is_none() && slot.pending.is_empty())
        {
            self.conversations.remove(&conv);
        }
        if !self.has_runnable(conv) {
            self.waiting_conversations.retain(|queued| *queued != conv);
        }
    }

    pub(super) fn evict_retained(&mut self, limits: &LoopLimits) {
        while self.retained_order.len() > limits.max_retained_executions.get() {
            let Some(oldest) = self.retained_order.pop_front() else {
                break;
            };
            if self.executions.get(&oldest).is_some_and(|e| !e.active) {
                self.executions.remove(&oldest);
            }
        }
    }
}
