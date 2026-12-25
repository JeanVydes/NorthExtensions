//! Command decoding, deterministic identity derivation, and service dispatch
//! for the Agent Loop RAEP operation.

use super::input::decode_user_message;
use super::project::{
    project_cancel, project_outcome, project_page, project_receipt, project_remove,
};
use crate::service::{LoopService, OperationAuthority};
use crate::{
    CancelTarget, DeliveryPolicy, InputId, LoopError, LoopExecutionId, ObservationCursor,
    ObserveRequest, SubmitRequest, WakePolicy,
};
use north_agent_loop_contract::{WireCommand, WireDelivery, WireInputPart, WireResponse, WireWake};
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, OperationId};
use north_operation_api::{InvocationView, ResourceRef, RuntimeError, SessionBinding};
use sha2::{Digest, Sha256};
use std::str::FromStr;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
pub(super) async fn dispatch(
    service: &LoopService,
    invocation: &InvocationView,
    cancellation: CancellationToken,
    mut command: WireCommand,
    session_binding: &dyn SessionBinding,
) -> Result<WireResponse, RuntimeError> {
    let authority = OperationAuthority::new(invocation).ok_or(RuntimeError::NotFound)?;
    verify_session_agent(invocation, &mut command, session_binding).await?;
    match command {
        WireCommand::Run {
            conversation,
            agent,
            task,
            parts,
            delivery,
            wake,
            input_id,
        } => {
            let req = build_request(
                invocation,
                &conversation,
                agent.as_deref(),
                task,
                parts,
                delivery,
                wake,
                input_id.as_deref(),
            )?;
            let outcome = service
                .run_authorized(req, cancellation, Some(authority))
                .await
                .map_err(failure)?;
            Ok(WireResponse::Outcome(project_outcome(&outcome)))
        }
        WireCommand::Submit {
            conversation,
            agent,
            task,
            parts,
            delivery,
            wake,
            input_id,
        } => {
            let req = build_request(
                invocation,
                &conversation,
                agent.as_deref(),
                task,
                parts,
                delivery,
                wake,
                input_id.as_deref(),
            )?;
            let receipt = service
                .submit_authorized(req, authority)
                .await
                .map_err(failure)?;
            Ok(WireResponse::Receipt(project_receipt(&receipt)))
        }
        other => dispatch_control(service, other, &authority).await,
    }
}

async fn dispatch_control(
    service: &LoopService,
    command: WireCommand,
    authority: &OperationAuthority,
) -> Result<WireResponse, RuntimeError> {
    match command {
        WireCommand::Cancel {
            execution,
            conversation,
        } => {
            let target = match (execution, conversation) {
                (Some(exec), None) => CancelTarget::Execution(
                    LoopExecutionId::from_str(&exec)
                        .map_err(|_| RuntimeError::InvalidIdentifier)?,
                ),
                (None, Some(conv)) => CancelTarget::ActiveConversation(
                    ConversationId::from_str(&conv).map_err(|_| RuntimeError::InvalidIdentifier)?,
                ),
                _ => return Err(RuntimeError::InvalidIdentifier),
            };
            let outcome = service
                .cancel_authorized(target, authority)
                .map_err(failure)?;
            Ok(WireResponse::Cancel(project_cancel(outcome)))
        }
        WireCommand::RemovePending {
            conversation,
            input_id,
        } => {
            let conv = ConversationId::from_str(&conversation)
                .map_err(|_| RuntimeError::InvalidIdentifier)?;
            let input =
                InputId::from_str(&input_id).map_err(|_| RuntimeError::InvalidIdentifier)?;
            let outcome = service
                .remove_authorized(conv, input, authority)
                .map_err(failure)?;
            Ok(WireResponse::RemovePending {
                status: project_remove(outcome).to_owned(),
            })
        }
        WireCommand::Observe {
            execution,
            after,
            limit,
        } => {
            let exec = LoopExecutionId::from_str(&execution)
                .map_err(|_| RuntimeError::InvalidIdentifier)?;
            let page = service
                .observe_authorized(
                    ObserveRequest {
                        execution: exec,
                        after: after.map(ObservationCursor::new),
                        limit: limit.unwrap_or(64),
                    },
                    authority,
                )
                .map_err(failure)?;
            Ok(WireResponse::Observation(project_page(&page)))
        }
        WireCommand::Active { conversation } => {
            let conv = ConversationId::from_str(&conversation)
                .map_err(|_| RuntimeError::InvalidIdentifier)?;
            let active = service
                .active_authorized(conv, authority)
                .map_err(failure)?;
            Ok(WireResponse::Active {
                execution: active.map(|id| id.to_string()),
            })
        }
        WireCommand::Await { execution } => {
            let exec = LoopExecutionId::from_str(&execution)
                .map_err(|_| RuntimeError::InvalidIdentifier)?;
            let outcome = service
                .await_authorized(exec, authority)
                .await
                .map_err(failure)?;
            Ok(WireResponse::Outcome(project_outcome(&outcome)))
        }
        WireCommand::Run { .. } | WireCommand::Submit { .. } => {
            Err(RuntimeError::InvalidIdentifier)
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "decodes one complete RAEP Run or Submit command into a typed SubmitRequest"
)]
fn build_request(
    context: &InvocationView,
    conversation: &str,
    agent: Option<&str>,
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

async fn verify_session_agent(
    invocation: &InvocationView,
    command: &mut WireCommand,
    session_binding: &dyn SessionBinding,
) -> Result<(), RuntimeError> {
    let (WireCommand::Run {
        agent: agent_slot, ..
    }
    | WireCommand::Submit {
        agent: agent_slot, ..
    }) = command
    else {
        return Ok(());
    };
    let ResourceRef::Session(session) = invocation.resource() else {
        return Err(RuntimeError::NotFound);
    };
    let bound = session_binding
        .agent_for_session(invocation.principal(), session)
        .await?
        .ok_or_else(|| RuntimeError::Denied {
            reason: "session agent binding missing".to_owned(),
        })?;
    match agent_slot.as_deref() {
        Some(requested) if requested == bound.as_str() => Ok(()),
        Some(_) => Err(RuntimeError::Denied {
            reason: "session agent mismatch".to_owned(),
        }),
        None => {
            // Pin omitted agent to the session-bound agent so default resolution
            // cannot execute a different agent than the one bound to this session.
            *agent_slot = Some(bound);
            Ok(())
        }
    }
}

fn failure(error: LoopError) -> RuntimeError {
    match error {
        LoopError::UnknownAgent
        | LoopError::ConversationNotFound
        | LoopError::ExecutionNotFound => RuntimeError::NotFound,
        LoopError::OutcomeUnknown => RuntimeError::OutcomeUnknown {
            message: "the agent loop outcome is unknown".to_owned(),
        },
        LoopError::Unauthorized => RuntimeError::Denied {
            reason: "unauthorized".to_owned(),
        },
        other => RuntimeError::Failed {
            message: other.to_string(),
            retryable: false,
        },
    }
}

impl From<WireDelivery> for DeliveryPolicy {
    fn from(value: WireDelivery) -> Self {
        match value {
            WireDelivery::Submit => Self::Submit,
            WireDelivery::Steer => Self::Steer,
            WireDelivery::Enqueue => Self::Enqueue,
            WireDelivery::Interrupt => Self::Interrupt,
        }
    }
}

impl From<WireWake> for WakePolicy {
    fn from(value: WireWake) -> Self {
        match value {
            WireWake::None => Self::None,
            WireWake::WakeIfIdle => Self::WakeIfIdle,
        }
    }
}
