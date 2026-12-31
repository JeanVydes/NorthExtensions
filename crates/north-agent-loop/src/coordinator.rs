//! Linearized per-conversation scheduler, pending queue, and execution table.
//!
//! All state transitions happen under a single fast non-blocking mutex that is
//! never held across `.await`.

mod authority;
mod control;
mod handoff;
mod reclaim;
mod types;

pub(crate) use types::{
    AdmittedInput, AdmittedReceipt, Dispatch, InputFingerprint, PreallocatedExecution,
    SteerBoundary,
};

use crate::error::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::limits::LoopLimits;
use crate::request::{DeliveryPolicy, SubmitDisposition, SubmitReceipt, WakePolicy};
use crate::ring::ExecutionRecord;
use north_conversations::ConversationId;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use types::{ConversationSlot, ExecutionEntry, InputState};

/// Guarded coordinator state shared by all operations on one loop instance.
pub(crate) struct Coordinator {
    shutting_down: bool,
    conversations: HashMap<ConversationId, ConversationSlot>,
    executions: HashMap<LoopExecutionId, ExecutionEntry>,
    retained_order: VecDeque<LoopExecutionId>,
    inputs: HashMap<(ConversationId, InputId), InputState>,
    terminal_input_order: VecDeque<(ConversationId, InputId)>,
    history_epoch: u64,
    waiting_conversations: VecDeque<ConversationId>,
    total_pending: usize,
}

impl Coordinator {
    pub(crate) fn new() -> Self {
        Self {
            shutting_down: false,
            conversations: HashMap::new(),
            executions: HashMap::new(),
            retained_order: VecDeque::new(),
            inputs: HashMap::new(),
            terminal_input_order: VecDeque::new(),
            history_epoch: 0,
            waiting_conversations: VecDeque::new(),
            total_pending: 0,
        }
    }

    /// Monotonic counter incremented whenever a committed input record is
    /// evicted from memory, used to detect stale negative store lookups.
    pub(crate) fn history_epoch(&self) -> u64 {
        self.history_epoch
    }

    /// Admits an input or reconciles a duplicate `InputId` after verifying
    /// exact semantic equivalence via [`InputFingerprint`].
    pub(crate) fn admit(
        &mut self,
        input: AdmittedInput,
        prior: Option<crate::ReconciliationState>,
        wait_for_execution: bool,
        permits: &Arc<Semaphore>,
        shutdown: &CancellationToken,
        limits: &LoopLimits,
    ) -> Result<(AdmittedReceipt, Option<Dispatch>), LoopError> {
        if self.shutting_down {
            return Err(LoopError::ShuttingDown);
        }
        self.check_authority(&input)?;
        let key = (input.conversation, input.input);
        // Prefer the current state if an execution advanced during the store
        // lookup. An evicted or removed prior receipt must never start fresh work.
        if let Some(existing) = self.reconcile(key, input.fingerprint)?.or(prior) {
            let record = match &existing {
                crate::ReconciliationState::Active { execution, .. }
                | crate::ReconciliationState::Failed { execution, .. } => {
                    self.execution_record(*execution)
                }
                _ => None,
            };
            return Ok((
                AdmittedReceipt {
                    receipt: SubmitReceipt {
                        input: input.input,
                        conversation: input.conversation,
                        disposition: SubmitDisposition::Duplicate(existing),
                    },
                    record,
                },
                None,
            ));
        }
        let conv = input.conversation;
        if self
            .conversations
            .get(&conv)
            .is_some_and(|slot| slot.active.is_some())
        {
            if wait_for_execution && input.delivery != DeliveryPolicy::Interrupt {
                return Err(LoopError::Capacity);
            }
            return self.admit_while_active(input, shutdown, limits);
        }
        if input.wake == WakePolicy::None {
            if wait_for_execution {
                return Err(LoopError::Capacity);
            }
            self.push_pending(input, limits)?;
            return Ok((
                AdmittedReceipt {
                    receipt: SubmitReceipt {
                        input: key.1,
                        conversation: conv,
                        disposition: SubmitDisposition::Queued { active: None },
                    },
                    record: None,
                },
                None,
            ));
        }
        let Ok(permit) = Arc::clone(permits).try_acquire_owned() else {
            if wait_for_execution || matches!(input.delivery, DeliveryPolicy::Submit) {
                return Err(LoopError::Capacity);
            }
            self.push_pending(input, limits)?;
            if !self.waiting_conversations.contains(&conv) {
                self.waiting_conversations.push_back(conv);
            }
            return Ok((
                AdmittedReceipt {
                    receipt: SubmitReceipt {
                        input: key.1,
                        conversation: conv,
                        disposition: SubmitDisposition::Queued { active: None },
                    },
                    record: None,
                },
                None,
            ));
        };
        let dispatch = self.start_execution(input, Arc::new(permit), shutdown, limits);
        let record = Arc::clone(&dispatch.record);
        Ok((
            AdmittedReceipt {
                receipt: SubmitReceipt {
                    input: key.1,
                    conversation: conv,
                    disposition: SubmitDisposition::Started {
                        execution: dispatch.id,
                    },
                },
                record: Some(record),
            },
            Some(dispatch),
        ))
    }

    fn admit_while_active(
        &mut self,
        mut input: AdmittedInput,
        shutdown: &CancellationToken,
        limits: &LoopLimits,
    ) -> Result<(AdmittedReceipt, Option<Dispatch>), LoopError> {
        let conv = input.conversation;
        let input_id = input.input;
        let (active_id, finishing, accepts_steer) = self
            .conversations
            .get(&conv)
            .and_then(|slot| {
                slot.active
                    .as_ref()
                    .map(|a| (a.id, a.finishing, a.accepts_steer(&input)))
            })
            .ok_or(LoopError::OutcomeUnknown)?;
        match input.delivery {
            DeliveryPolicy::Submit => Err(LoopError::Capacity),
            DeliveryPolicy::Steer if !finishing && accepts_steer => {
                self.push_pending(input, limits)?;
                Ok((
                    AdmittedReceipt {
                        receipt: SubmitReceipt {
                            input: input_id,
                            conversation: conv,
                            disposition: SubmitDisposition::Steered { active: active_id },
                        },
                        record: self.execution_record(active_id),
                    },
                    None,
                ))
            }
            DeliveryPolicy::Steer | DeliveryPolicy::Enqueue => {
                self.push_pending(input, limits)?;
                Ok((
                    AdmittedReceipt {
                        receipt: SubmitReceipt {
                            input: input_id,
                            conversation: conv,
                            disposition: SubmitDisposition::Queued {
                                active: Some(active_id),
                            },
                        },
                        record: None,
                    },
                    None,
                ))
            }
            DeliveryPolicy::Interrupt => {
                let replacement_id = LoopExecutionId::generate();
                let cancel = shutdown.child_token();
                let record = Arc::new(ExecutionRecord::new(
                    replacement_id,
                    conv,
                    input.authority.clone(),
                    limits.max_observations_per_execution.get(),
                    limits.max_observation_bytes.get(),
                ));
                self.insert_execution(replacement_id, cancel.clone(), Arc::clone(&record), false);
                input.preallocated = Some(PreallocatedExecution {
                    id: replacement_id,
                    cancel,
                    record: Arc::clone(&record),
                });
                if let Err(err) = self.push_pending(input, limits) {
                    self.executions.remove(&replacement_id);
                    return Err(err);
                }
                if let Some(active) = self
                    .conversations
                    .get(&conv)
                    .and_then(|s| s.active.as_ref())
                {
                    active.cancel.cancel();
                }
                Ok((
                    AdmittedReceipt {
                        receipt: SubmitReceipt {
                            input: input_id,
                            conversation: conv,
                            disposition: SubmitDisposition::Interrupting {
                                cancelling: active_id,
                                replacement: replacement_id,
                            },
                        },
                        record: Some(record),
                    },
                    None,
                ))
            }
        }
    }

    pub(crate) fn execution_record(&self, id: LoopExecutionId) -> Option<Arc<ExecutionRecord>> {
        self.executions
            .get(&id)
            .map(|entry| Arc::clone(&entry.record))
    }

    pub(crate) fn active_execution(&self, conversation: ConversationId) -> Option<LoopExecutionId> {
        self.conversations
            .get(&conversation)
            .and_then(|slot| slot.active.as_ref().map(|a| a.id))
    }

    fn push_pending(&mut self, input: AdmittedInput, limits: &LoopLimits) -> Result<(), LoopError> {
        let bytes = self
            .conversations
            .values()
            .flat_map(|s| &s.pending)
            .fold(input.bytes, |total, item| total.saturating_add(item.bytes));
        if bytes > limits.max_history_bytes.get()
            || self.total_pending >= limits.max_total_pending.get()
        {
            return Err(LoopError::PendingQueueFull);
        }
        let slot = self.conversations.entry(input.conversation).or_default();
        if slot.pending.len() >= limits.max_pending_per_conversation.get() {
            return Err(LoopError::PendingQueueFull);
        }
        let key = (input.conversation, input.input);
        let owner = input.provenance.clone();
        let fingerprint = input.fingerprint;
        slot.pending.push_back(input);
        self.total_pending = self.total_pending.saturating_add(1);
        self.inputs
            .insert(key, InputState::Pending { owner, fingerprint });
        Ok(())
    }
}
