//! Commit-before-remove steering, linearized terminal handoff, starvation-free
//! cross-conversation fairness, shutdown, and effective bounded reclamation.

use super::Coordinator;
use super::types::{ActiveSlot, AdmittedInput, Dispatch, InputState, SteerBoundary};

impl ActiveSlot {
    pub(super) fn accepts_steer(&self, item: &AdmittedInput) -> bool {
        use north_inference_api::ModelSelection as M;
        let same_model = match (item.model_override.as_ref(), self.model_override.as_ref()) {
            (Some(M::Binding(x)), Some(M::Binding(y))) => x == y,
            (
                Some(M::Model {
                    provider: p1,
                    model: m1,
                }),
                Some(M::Model {
                    provider: p2,
                    model: m2,
                }),
            ) => p1 == p2 && m1 == m2,
            (None, _) => true,
            _ => false,
        };
        (item.agent.is_none() || item.agent == self.agent)
            && same_model
            && (item.reasoning_override.is_none()
                || item.reasoning_override == self.reasoning_override)
    }
}
use crate::error::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::limits::LoopLimits;
use crate::outcome::RunOutcome;
use crate::request::{DeliveryPolicy, WakePolicy};
use crate::ring::ExecutionRecord;
use north_conversations::{ConversationId, MessageRef};
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;

impl Coordinator {
    /// Marks the oldest pending `Steer` input as in-flight and returns a clone
    /// WITHOUT removing it from the pending queue. Removal happens only in
    /// [`Self::complete_steer`] after durable commit succeeds; on commit failure
    /// [`Self::abort_steer`] leaves it safely pending.
    pub(crate) fn begin_next_steer(
        &mut self,
        conversation: ConversationId,
        execution: LoopExecutionId,
    ) -> Option<AdmittedInput> {
        let slot = self.conversations.get_mut(&conversation)?;
        let active = slot.active.as_ref()?;
        if active.id != execution {
            return None;
        }
        let item = slot.pending.iter_mut().find(|item| {
            item.delivery == DeliveryPolicy::Steer && !item.in_flight && active.accepts_steer(item)
        })?;
        item.in_flight = true;
        Some(item.clone())
    }

    /// Removes a committed steer from the pending queue and transitions its
    /// input state to `Committed` with bounded terminal retention.
    pub(crate) fn complete_steer(
        &mut self,
        conversation: ConversationId,
        input_id: InputId,
        execution: LoopExecutionId,
        reference: MessageRef,
        limits: &LoopLimits,
    ) {
        if let Some(slot) = self.conversations.get_mut(&conversation)
            && let Some(pos) = slot.pending.iter().position(|item| item.input == input_id)
        {
            let _ = slot.pending.remove(pos);
            self.total_pending = self.total_pending.saturating_sub(1);
        }
        self.mark_committed(conversation, input_id, execution, reference, limits);
    }

    /// Restores an in-flight steer to ordinary pending state if its storage
    /// commit failed before confirmation, preserving it and all later steers.
    pub(crate) fn abort_steer(&mut self, conversation: ConversationId, input_id: InputId) {
        if let Some(slot) = self.conversations.get_mut(&conversation)
            && let Some(item) = slot.pending.iter_mut().find(|item| item.input == input_id)
        {
            item.in_flight = false;
        }
    }

    /// Step A of the linearized terminal boundary: if any pending steer exists,
    /// keep the writer and continue; otherwise mark `finishing = true` so the
    /// writer can be released before publishing `Terminal` or handing off work.
    pub(crate) fn check_steer_or_begin_finish(
        &mut self,
        conversation: ConversationId,
        execution: LoopExecutionId,
    ) -> SteerBoundary {
        if !self.shutting_down
            && self.conversations.get(&conversation).is_some_and(|slot| {
                slot.active.as_ref().is_some_and(|active| {
                    active.id == execution
                        && slot.pending.iter().any(|item| {
                            item.delivery == DeliveryPolicy::Steer && active.accepts_steer(item)
                        })
                })
            })
        {
            return SteerBoundary::Continue;
        }
        if let Some(slot) = self.conversations.get_mut(&conversation)
            && let Some(active) = slot.active.as_mut()
            && active.id == execution
        {
            active.finishing = true;
        }
        SteerBoundary::ReadyToRelease
    }

    /// Records that `input_id` was atomically committed at `reference` and
    /// enforces bounded terminal input retention.
    pub(crate) fn mark_committed(
        &mut self,
        conversation: ConversationId,
        input_id: InputId,
        execution: LoopExecutionId,
        reference: MessageRef,
        limits: &LoopLimits,
    ) {
        let key = (conversation, input_id);
        if let Some(entry) = self.inputs.get_mut(&key) {
            let owner = entry.owner().clone();
            let fingerprint = entry.fingerprint();
            let was_committed = matches!(entry, InputState::Committed { .. });
            *entry = InputState::Committed {
                owner,
                fingerprint,
                execution,
                reference: Some(reference),
            };
            if !was_committed {
                self.terminal_input_order.push_back(key);
                self.evict_terminal_inputs(limits);
            }
        }
    }

    /// Step C of the linearized terminal boundary (called ONLY after the
    /// conversation writer is released): publishes terminal state, clears
    /// `active`, and hands off the global permit in starvation-free round-robin
    /// order across waiting conversations.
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
        self.evict_terminal_inputs(limits);
        let initial_input = self.conversations.get_mut(&conversation).and_then(|slot| {
            if slot.active.as_ref().map(|a| a.id) == Some(execution) {
                slot.active.take().map(|a| a.initial_input)
            } else {
                None
            }
        });
        if let Some(input_id) = initial_input {
            let key = (conversation, input_id);
            if matches!(self.inputs.get(&key), Some(InputState::Active { .. })) {
                self.inputs.remove(&key);
            }
        }
        if self.shutting_down {
            self.prune_conversation(conversation);
            return None;
        }
        if self.has_runnable(conversation) {
            if !self.waiting_conversations.contains(&conversation) {
                self.waiting_conversations.push_back(conversation);
            }
        } else {
            self.prune_conversation(conversation);
        }
        while let Some(next_conv) = self.waiting_conversations.pop_front() {
            if self
                .conversations
                .get(&next_conv)
                .is_some_and(|s| s.active.is_some())
            {
                continue;
            }
            if let Some(next_input) = self.pop_runnable(next_conv) {
                return Some(self.start_execution(next_input, permit, shutdown, limits));
            }
            self.prune_conversation(next_conv);
        }
        None
    }

    pub(super) fn has_runnable(&self, conversation: ConversationId) -> bool {
        self.conversations.get(&conversation).is_some_and(|slot| {
            slot.pending.iter().any(|item| {
                item.delivery == DeliveryPolicy::Interrupt || item.wake == WakePolicy::WakeIfIdle
            })
        })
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
                input.authority.clone(),
                limits.max_observations_per_execution.get(),
                limits.max_observation_bytes.get(),
            ));
            self.insert_execution(id, cancel.clone(), Arc::clone(&record), true);
            (id, cancel, record)
        };
        let key = (conv, input.input);
        let owner = input.provenance.clone();
        let fingerprint = input.fingerprint;
        self.inputs.insert(
            key,
            InputState::Active {
                owner,
                fingerprint,
                execution: id,
            },
        );
        let slot = self.conversations.entry(conv).or_default();
        slot.active = Some(ActiveSlot {
            id,
            initial_input: input.input,
            agent: input.agent.clone(),
            model_override: input.model_override.clone(),
            reasoning_override: input.reasoning_override,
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
}
