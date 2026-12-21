//! Steering extraction, linearized terminal handoff, shutdown, and bounded
//! state reclamation for [`super::Coordinator`].

use super::Coordinator;
use super::types::{
    ActiveSlot, AdmittedInput, Dispatch, ExecutionEntry, InputState, SteerBoundary,
};
use crate::error::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::limits::LoopLimits;
use crate::outcome::RunOutcome;
use crate::request::{DeliveryPolicy, WakePolicy};
use crate::ring::ExecutionRecord;
use north_conversations::{ConversationId, MessageRef};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;

impl Coordinator {
    /// Atomically drains pending `Steer` inputs for `execution` at a valid
    /// transcript boundary.
    pub(crate) fn take_steers(
        &mut self,
        conversation: ConversationId,
        execution: LoopExecutionId,
    ) -> Vec<AdmittedInput> {
        let Some(slot) = self.conversations.get_mut(&conversation) else {
            return Vec::new();
        };
        if slot.active.as_ref().map(|a| a.id) != Some(execution) {
            return Vec::new();
        }
        let mut taken = Vec::new();
        let mut kept = VecDeque::with_capacity(slot.pending.len());
        while let Some(item) = slot.pending.pop_front() {
            if item.delivery == DeliveryPolicy::Steer {
                self.total_pending = self.total_pending.saturating_sub(1);
                if let Some(entry) = self.inputs.get_mut(&(conversation, item.input)) {
                    let owner = entry.owner().clone();
                    *entry = InputState::Active { owner, execution };
                }
                taken.push(item);
            } else {
                kept.push_back(item);
            }
        }
        slot.pending = kept;
        taken
    }

    /// Step A of the linearized terminal boundary: if steers arrived, continue;
    /// otherwise mark `finishing = true` so the writer can be released before
    /// publishing `Terminal` or starting a queued execution.
    pub(crate) fn check_steer_or_begin_finish(
        &mut self,
        conversation: ConversationId,
        execution: LoopExecutionId,
    ) -> SteerBoundary {
        if !self.shutting_down {
            let steers = self.take_steers(conversation, execution);
            if !steers.is_empty() {
                return SteerBoundary::Continue(steers);
            }
        }
        if let Some(slot) = self.conversations.get_mut(&conversation)
            && let Some(active) = slot.active.as_mut()
            && active.id == execution
        {
            active.finishing = true;
        }
        SteerBoundary::ReadyToRelease
    }

    /// Records that `input_id` was atomically committed at `reference`.
    pub(crate) fn mark_committed(
        &mut self,
        conversation: ConversationId,
        input_id: InputId,
        execution: LoopExecutionId,
        reference: MessageRef,
    ) {
        if let Some(entry) = self.inputs.get_mut(&(conversation, input_id)) {
            let owner = entry.owner().clone();
            *entry = InputState::Committed {
                owner,
                execution,
                reference: Some(reference),
            };
        }
    }

    /// Step C of the linearized terminal boundary (called ONLY after the
    /// conversation writer is released): publishes terminal state, clears
    /// `active`, and hands off the global permit to the next runnable work.
    pub(crate) fn finalize_and_handoff(
        &mut self,
        conversation: ConversationId,
        execution: LoopExecutionId,
        outcome: Result<RunOutcome, LoopError>,
        permit: Arc<OwnedSemaphorePermit>,
        shutdown: &CancellationToken,
        limits: &LoopLimits,
    ) -> Option<Dispatch> {
        if let Some(entry) = self.executions.get_mut(&execution) {
            entry.active = false;
            entry.record.finish(outcome);
            self.retained_order.push_back(execution);
        }
        self.evict_retained(limits);
        if let Some(slot) = self.conversations.get_mut(&conversation)
            && slot.active.as_ref().map(|a| a.id) == Some(execution)
        {
            slot.active = None;
        }
        if self.shutting_down {
            self.prune_conversation(conversation);
            return None;
        }
        if let Some(next_input) = self.pop_runnable(conversation) {
            return Some(self.start_execution(next_input, permit, shutdown, limits));
        }
        self.prune_conversation(conversation);
        while let Some(waiting_conv) = self.waiting_conversations.pop_front() {
            if self
                .conversations
                .get(&waiting_conv)
                .is_some_and(|s| s.active.is_some())
            {
                continue;
            }
            if let Some(next_input) = self.pop_runnable(waiting_conv) {
                return Some(self.start_execution(next_input, permit, shutdown, limits));
            }
            self.prune_conversation(waiting_conv);
        }
        None
    }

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
                if let Some(pre) = pending.preallocated {
                    pre.record.finish(Err(LoopError::ShuttingDown));
                }
            }
        }
    }

    pub(super) fn pop_runnable(&mut self, conversation: ConversationId) -> Option<AdmittedInput> {
        let slot = self.conversations.get_mut(&conversation)?;
        if let Some(pos) = slot
            .pending
            .iter()
            .position(|item| item.delivery == DeliveryPolicy::Interrupt)
        {
            self.total_pending = self.total_pending.saturating_sub(1);
            return slot.pending.remove(pos);
        }
        if let Some(pos) = slot
            .pending
            .iter()
            .position(|item| item.wake == WakePolicy::WakeIfIdle)
        {
            self.total_pending = self.total_pending.saturating_sub(1);
            return slot.pending.remove(pos);
        }
        None
    }

    pub(super) fn start_execution(
        &mut self,
        mut input: AdmittedInput,
        permit: Arc<OwnedSemaphorePermit>,
        shutdown: &CancellationToken,
        limits: &LoopLimits,
    ) -> Dispatch {
        let conv = input.conversation;
        let (id, cancel, record) = if let Some(pre) = input.preallocated.take() {
            if let Some(entry) = self.executions.get_mut(&pre.id) {
                entry.active = true;
            }
            (pre.id, pre.cancel, pre.record)
        } else {
            let id = LoopExecutionId::generate();
            let cancel = shutdown.child_token();
            let record = Arc::new(ExecutionRecord::new(
                id,
                conv,
                limits.max_observations_per_execution.get(),
            ));
            self.insert_execution(id, cancel.clone(), Arc::clone(&record), true);
            (id, cancel, record)
        };
        let key = (conv, input.input);
        let owner = input.provenance.clone();
        self.record_input(
            key,
            InputState::Active {
                owner,
                execution: id,
            },
            limits,
        );
        let slot = self.conversations.entry(conv).or_default();
        slot.active = Some(ActiveSlot {
            id,
            cancel: cancel.clone(),
            finishing: false,
        });
        Dispatch {
            id,
            input,
            cancel,
            record,
            permit,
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

    pub(super) fn record_input(
        &mut self,
        key: (ConversationId, InputId),
        state: InputState,
        limits: &LoopLimits,
    ) {
        if !self.inputs.contains_key(&key) {
            self.input_order.push_back(key);
        }
        self.inputs.insert(key, state);
        let max_inputs = limits.max_retained_executions.get().saturating_mul(4);
        while self.input_order.len() > max_inputs {
            let Some(oldest) = self.input_order.front().copied() else {
                break;
            };
            if matches!(
                self.inputs.get(&oldest),
                Some(InputState::Pending { .. } | InputState::Active { .. })
            ) {
                break;
            }
            let _ = self.input_order.pop_front();
            self.inputs.remove(&oldest);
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
    }

    fn evict_retained(&mut self, limits: &LoopLimits) {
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
