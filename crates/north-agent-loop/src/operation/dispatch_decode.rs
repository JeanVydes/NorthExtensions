//! Decoding and scoped-identity helpers for Agent Loop RAEP commands.

use super::input::decode_user_message;
use crate::wire_contract::{
    WireDelivery, WireInputPart, WireModelOverride, WireReasoningOverride, WireWake,
};
use crate::{DeliveryPolicy, InputId, SubmitRequest, WakePolicy};
use norte_core::{ModelId, ProviderId, ReasoningEffort, ReasoningRequest};
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, OperationId};
use north_inference_api::ModelSelection;
use north_operation_api::{InvocationView, RuntimeError};
use north_selection::BindingAlias;
use sha2::{Digest, Sha256};
use std::str::FromStr;
use uuid::Uuid;

#[allow(
    clippy::too_many_arguments,
    reason = "decodes one complete RAEP Run or Submit command into a typed SubmitRequest"
)]
pub(super) fn build_request(
    context: &InvocationView,
    conversation: &str,
    agent: Option<&str>,
    model: Option<WireModelOverride>,
    reasoning: Option<WireReasoningOverride>,
    task: Option<String>,
    parts: Option<Vec<WireInputPart>>,
    delivery: Option<WireDelivery>,
    wake: Option<WireWake>,
    input_id: Option<&str>,
) -> Result<SubmitRequest, RuntimeError> {
    let message = decode_user_message(task, parts)?;
    let conversation =
        ConversationId::from_str(conversation).map_err(|_| RuntimeError::InvalidIdentifier)?;
    let agent = agent
        .map(AgentId::new)
        .transpose()
        .map_err(|_| RuntimeError::InvalidIdentifier)?;
    let model_override = decode_model_override(model)?;
    let reasoning_override = decode_reasoning_override(reasoning)?;
    let input = match input_id {
        Some(raw) => InputId::from_str(raw).map_err(|_| RuntimeError::InvalidIdentifier)?,
        None => InputId::from_uuid(derive_uuid(
            b"north.agent-loop.input/v2",
            &scoped_seed(context, context.invocation().as_str()),
        )),
    };
    let input_seed = scoped_seed(context, &input.to_string());
    Ok(SubmitRequest {
        conversation,
        agent,
        model_override,
        reasoning_override,
        input,
        operation: OperationId::from_uuid(derive_uuid(
            b"north.agent-loop.operation/v2",
            &input_seed,
        ))
        .map_err(|_| RuntimeError::InvalidIdentifier)?,
        item: ItemId::from_uuid(derive_uuid(b"north.agent-loop.item/v2", &input_seed))
            .map_err(|_| RuntimeError::InvalidIdentifier)?,
        message,
        delivery: delivery.map_or(DeliveryPolicy::Submit, DeliveryPolicy::from),
        wake: wake.map_or(WakePolicy::WakeIfIdle, WakePolicy::from),
    })
}

fn decode_model_override(
    value: Option<WireModelOverride>,
) -> Result<Option<ModelSelection>, RuntimeError> {
    match value {
        None => Ok(None),
        Some(WireModelOverride::Binding { binding }) => BindingAlias::new(binding)
            .map(|alias| Some(ModelSelection::Binding(alias)))
            .map_err(|_| RuntimeError::InvalidIdentifier),
        Some(WireModelOverride::Model { provider, model }) => Ok(Some(ModelSelection::Model {
            provider: ProviderId::new(provider).map_err(|_| RuntimeError::InvalidIdentifier)?,
            model: ModelId::new(model).map_err(|_| RuntimeError::InvalidIdentifier)?,
        })),
    }
}

fn decode_reasoning_override(
    value: Option<WireReasoningOverride>,
) -> Result<Option<ReasoningRequest>, RuntimeError> {
    match value {
        None => Ok(None),
        Some(WireReasoningOverride::Auto) => Ok(Some(ReasoningRequest::Automatic)),
        Some(WireReasoningOverride::Off) => Ok(Some(ReasoningRequest::Disabled)),
        Some(WireReasoningOverride::Budget { tokens }) => {
            Ok(Some(ReasoningRequest::Budget(tokens)))
        }
        Some(WireReasoningOverride::Effort { effort }) => {
            let parsed = match effort.to_ascii_lowercase().as_str() {
                "minimal" => ReasoningEffort::Minimal,
                "low" => ReasoningEffort::Low,
                "medium" => ReasoningEffort::Medium,
                "high" => ReasoningEffort::High,
                "xhigh" => ReasoningEffort::XHigh,
                "max" => ReasoningEffort::Max,
                _ => {
                    return Err(RuntimeError::Failed {
                        message: format!(
                            "unknown reasoning effort '{effort}'; valid efforts: minimal, low, medium, high, xhigh, max"
                        ),
                        retryable: false,
                    });
                }
            };
            Ok(Some(ReasoningRequest::Effort(parsed)))
        }
    }
}

fn scoped_seed(context: &InvocationView, seed: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"north.agent-loop.operation-scope/v1");
    let principal = context.principal();
    let session = match context.resource() {
        north_operation_api::ResourceRef::Session(id) => id.as_str(),
        _ => "",
    };
    feed_scope(&mut hash, Some(principal.subject.as_str()));
    match &principal.tenant {
        Some(tenant) => feed_scope(&mut hash, Some(tenant.as_str())),
        None => feed_scope(&mut hash, None),
    }
    feed_scope(&mut hash, Some(session));
    feed_scope(&mut hash, Some(seed));
    hash.finalize().into()
}

fn feed_scope(hash: &mut Sha256, field: Option<&str>) {
    match field {
        Some(value) => {
            hash.update([1]);
            hash.update(u64::try_from(value.len()).unwrap_or(u64::MAX).to_be_bytes());
            hash.update(value.as_bytes());
        }
        None => hash.update([0]),
    }
}

fn derive_uuid(domain: &[u8], seed: &[u8]) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(b"\0");
    hash.update(seed);
    let digest = hash.finalize();
    let mut bytes = [0_u8; 16];
    if let Some(head) = digest.get(..16) {
        for (target, source) in bytes.iter_mut().zip(head) {
            *target = *source;
        }
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        match index {
            6 => *byte = (*byte & 0x0f) | 0x70,
            8 => *byte = (*byte & 0x3f) | 0x80,
            _ => {}
        }
    }
    Uuid::from_bytes(bytes)
}
