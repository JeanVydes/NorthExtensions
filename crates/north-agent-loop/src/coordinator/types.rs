//! Internal data types owned by the per-conversation coordinator.

use crate::identity::{InputId, LoopExecutionId};
use crate::request::{DeliveryPolicy, WakePolicy};
use crate::ring::ExecutionRecord;
use norte_core::Message;
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, MessageProvenance, MessageRef, OperationId};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;

/// One validated input carried through admission, queuing, and commit.
pub(crate) struct AdmittedInput {
    pub(crate) conversation: ConversationId,
    pub(crate) agent: Option<AgentId>,
    pub(crate) input: InputId,
    pub(crate) operation: OperationId,
    pub(crate) item: ItemId,
    pub(crate) message: Message,
    pub(crate) provenance: MessageProvenance,
    pub(crate) delivery: DeliveryPolicy,
    pub(crate) wake: WakePolicy,
    pub(crate) preallocated: Option<PreallocatedExecution>,
}

/// Pre-allocated execution slot for an `Interrupt` replacement so callers can
/// immediately observe or await it while the prior execution settles.
pub(crate) struct PreallocatedExecution {
    pub(crate) id: LoopExecutionId,
    pub(crate) cancel: CancellationToken,
    pub(crate) record: Arc<ExecutionRecord>,
}

/// Ready-to-spawn execution owning a global permit and its execution record.
pub(crate) struct Dispatch {
    pub(crate) id: LoopExecutionId,
    pub(crate) input: AdmittedInput,
    pub(crate) cancel: CancellationToken,
    pub(crate) record: Arc<ExecutionRecord>,
    pub(crate) permit: Arc<OwnedSemaphorePermit>,
}

/// Result of checking for newly arrived steers at the linearized terminal
/// boundary before releasing the conversation writer.
pub(crate) enum SteerBoundary {
    /// Steered inputs arrived before finalization; keep writer and continue.
    Continue(Vec<AdmittedInput>),
    /// No steers pending; slot is marked finishing so writer can release safely.
    ReadyToRelease,
}

pub(super) struct ActiveSlot {
    pub(super) id: LoopExecutionId,
    pub(super) cancel: CancellationToken,
    pub(super) finishing: bool,
}

#[derive(Default)]
pub(super) struct ConversationSlot {
    pub(super) active: Option<ActiveSlot>,
    pub(super) pending: VecDeque<AdmittedInput>,
}

pub(super) struct ExecutionEntry {
    pub(super) cancel: CancellationToken,
    pub(super) record: Arc<ExecutionRecord>,
    pub(super) active: bool,
}

pub(super) enum InputState {
    Pending {
        owner: MessageProvenance,
    },
    Active {
        owner: MessageProvenance,
        execution: LoopExecutionId,
    },
    Committed {
        owner: MessageProvenance,
        execution: LoopExecutionId,
        reference: Option<MessageRef>,
    },
}

impl InputState {
    pub(super) fn owner(&self) -> &MessageProvenance {
        match self {
            Self::Pending { owner }
            | Self::Active { owner, .. }
            | Self::Committed { owner, .. } => owner,
        }
    }
}
