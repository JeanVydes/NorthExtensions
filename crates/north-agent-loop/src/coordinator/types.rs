//! Internal data types owned by the per-conversation coordinator.

use crate::error::LoopError;
use crate::identity::{InputId, LoopExecutionId};
use crate::request::{DeliveryPolicy, WakePolicy};
use crate::ring::ExecutionRecord;
use crate::service::OperationAuthority;
use norte_core::Message;
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, MessageProvenance, MessageRef, OperationId};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;

/// Canonical SHA-256 semantic fingerprint of an admitted input request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputFingerprint([u8; 32]);

impl InputFingerprint {
    pub(crate) fn bind(self, subject: &str, tenant: Option<&str>, session: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"north.agent-loop.operation-authority/v1\0");
        hash.update(self.0);
        feed(&mut hash, subject.as_bytes());
        match tenant {
            Some(tenant) => {
                hash.update([1]);
                feed(&mut hash, tenant.as_bytes());
            }
            None => hash.update([0]),
        }
        feed(&mut hash, session.as_bytes());
        Self(hash.finalize().into())
    }
    /// Computes a deterministic domain-separated digest over every semantic
    /// field of an admitted input so duplicate `InputId` reconciliation rejects
    /// conflicting content, provenance, agent, identity, or delivery/wake policy.
    #[allow(
        clippy::too_many_arguments,
        reason = "hashes every semantic field of an admitted input in one canonical place"
    )]
    pub(crate) fn compute(
        conversation: ConversationId,
        agent: Option<&AgentId>,
        model_override: Option<&north_inference_api::ModelSelection>,
        reasoning_override: Option<norte_core::ReasoningRequest>,
        operation: OperationId,
        item: ItemId,
        message: &Message,
        provenance: &MessageProvenance,
        delivery: DeliveryPolicy,
        wake: WakePolicy,
    ) -> Result<(Self, usize), LoopError> {
        let mut hasher = Sha256::new();
        hasher.update(b"north.agent-loop.input-fingerprint/v2\0");
        feed(&mut hasher, conversation.to_string().as_bytes());
        match agent {
            Some(id) => {
                hasher.update([1_u8]);
                feed(&mut hasher, id.as_str().as_bytes());
            }
            None => hasher.update([0_u8]),
        }
        hash_model_override(&mut hasher, model_override);
        hash_reasoning_override(&mut hasher, reasoning_override);
        feed(&mut hasher, operation.to_string().as_bytes());
        feed(&mut hasher, item.to_string().as_bytes());
        match provenance {
            MessageProvenance::User => hasher.update([1_u8]),
            MessageProvenance::Model => hasher.update([2_u8]),
            MessageProvenance::Extension {
                extension,
                visibility,
            } => {
                hasher.update([3_u8]);
                feed(&mut hasher, extension.as_str().as_bytes());
                hasher.update([match visibility {
                    north_conversations::ExtensionVisibility::Internal => 0_u8,
                    north_conversations::ExtensionVisibility::UserVisible => 1_u8,
                    north_conversations::ExtensionVisibility::ActivityOnly => 2_u8,
                }]);
            }
        }
        hasher.update([match delivery {
            DeliveryPolicy::Submit => 1_u8,
            DeliveryPolicy::Steer => 2_u8,
            DeliveryPolicy::Enqueue => 3_u8,
            DeliveryPolicy::Interrupt => 4_u8,
        }]);
        hasher.update([match wake {
            WakePolicy::None => 0_u8,
            WakePolicy::WakeIfIdle => 1_u8,
        }]);
        let mut encoded = BoundedMessage(Vec::new());
        serde_json::to_writer(&mut encoded, message).map_err(|_| LoopError::InvalidInput)?;
        let encoded = encoded.0;
        feed(&mut hasher, &encoded);
        Ok((Self(hasher.finalize().into()), encoded.len()))
    }
}

fn feed(hasher: &mut Sha256, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_le_bytes());
    hasher.update(bytes);
}

fn hash_model_override(hasher: &mut Sha256, value: Option<&north_inference_api::ModelSelection>) {
    match value {
        None => hasher.update([0_u8]),
        Some(north_inference_api::ModelSelection::Binding(alias)) => {
            hasher.update([1_u8]);
            feed(hasher, alias.as_str().as_bytes());
        }
        Some(north_inference_api::ModelSelection::Model { provider, model }) => {
            hasher.update([2_u8]);
            feed(hasher, provider.as_str().as_bytes());
            feed(hasher, model.as_str().as_bytes());
        }
    }
}

fn hash_reasoning_override(hasher: &mut Sha256, value: Option<norte_core::ReasoningRequest>) {
    use norte_core::ReasoningRequest as R;
    match value {
        None => hasher.update([0_u8]),
        Some(R::Automatic) => hasher.update([1_u8]),
        Some(R::Disabled) => hasher.update([2_u8]),
        Some(R::Effort(effort)) => {
            hasher.update([3_u8]);
            hasher.update([match effort {
                norte_core::ReasoningEffort::Minimal => 1_u8,
                norte_core::ReasoningEffort::Low => 2_u8,
                norte_core::ReasoningEffort::Medium => 3_u8,
                norte_core::ReasoningEffort::High => 4_u8,
                norte_core::ReasoningEffort::XHigh => 5_u8,
                norte_core::ReasoningEffort::Max => 6_u8,
                _ => 255_u8,
            }]);
        }
        Some(R::Budget(tokens)) => {
            hasher.update([4_u8]);
            hasher.update(tokens.to_le_bytes());
        }
        Some(_) => hasher.update([255_u8]),
    }
}

/// One validated input carried through admission, queuing, and commit.
#[derive(Clone)]
pub(crate) struct AdmittedInput {
    pub(crate) authority: Option<OperationAuthority>,
    pub(crate) bytes: usize,
    pub(crate) conversation: ConversationId,
    pub(crate) agent: Option<AgentId>,
    pub(crate) model_override: Option<north_inference_api::ModelSelection>,
    pub(crate) reasoning_override: Option<norte_core::ReasoningRequest>,
    pub(crate) input: InputId,
    pub(crate) operation: OperationId,
    pub(crate) item: ItemId,
    pub(crate) message: Message,
    pub(crate) provenance: MessageProvenance,
    pub(crate) delivery: DeliveryPolicy,
    pub(crate) wake: WakePolicy,
    pub(crate) fingerprint: InputFingerprint,
    pub(crate) in_flight: bool,
    pub(crate) preallocated: Option<PreallocatedExecution>,
}

/// Pre-allocated execution slot for an `Interrupt` replacement so callers can
/// immediately observe or await it while the prior execution settles.
#[derive(Clone)]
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

/// Receipt returned atomically with an optional handle to the associated
/// [`ExecutionRecord`] so `run()` never suffers an admission-to-eviction race.
pub(crate) struct AdmittedReceipt {
    pub(crate) receipt: crate::request::SubmitReceipt,
    pub(crate) record: Option<Arc<ExecutionRecord>>,
}

/// Result of checking for newly arrived steers at the linearized terminal
/// boundary before releasing the conversation writer.
pub(crate) enum SteerBoundary {
    /// At least one steered input is pending; keep writer and commit/continue.
    Continue,
    /// No steers pending; slot is marked finishing so writer can release safely.
    ReadyToRelease,
}

pub(super) struct ActiveSlot {
    pub(super) id: LoopExecutionId,
    pub(super) initial_input: InputId,
    pub(super) agent: Option<AgentId>,
    pub(super) model_override: Option<north_inference_api::ModelSelection>,
    pub(super) reasoning_override: Option<norte_core::ReasoningRequest>,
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
        fingerprint: InputFingerprint,
    },
    Active {
        owner: MessageProvenance,
        fingerprint: InputFingerprint,
        execution: LoopExecutionId,
    },
    Committed {
        owner: MessageProvenance,
        fingerprint: InputFingerprint,
        execution: LoopExecutionId,
        reference: Option<MessageRef>,
    },
}

impl InputState {
    pub(super) fn owner(&self) -> &MessageProvenance {
        match self {
            Self::Pending { owner, .. }
            | Self::Active { owner, .. }
            | Self::Committed { owner, .. } => owner,
        }
    }

    pub(super) fn fingerprint(&self) -> InputFingerprint {
        match self {
            Self::Pending { fingerprint, .. }
            | Self::Active { fingerprint, .. }
            | Self::Committed { fingerprint, .. } => *fingerprint,
        }
    }
}

// Bound escaped text, base64 expansion and metadata before hashing.
struct BoundedMessage(Vec<u8>);
impl std::io::Write for BoundedMessage {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(buf.len())
            > crate::request::MAX_INPUT_BYTES.saturating_mul(2)
        {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
