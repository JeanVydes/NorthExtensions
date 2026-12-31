//! Command dispatch for `north.agent-loop.execute` (`0.3.0`).

use super::dispatch_auth::verify_session_agent;
use super::dispatch_decode::build_request;
use super::dispatch_map::failure;
use super::project::{
    project_cancel, project_outcome, project_page, project_receipt, project_remove,
};
use crate::service::{LoopService, OperationAuthority};
use crate::wire_contract::{WireCommand, WireResponse};
use crate::{CancelTarget, InputId, LoopExecutionId, ObservationCursor, ObserveRequest};
use north_conversations::ConversationId;
use north_operation_api::{InvocationView, RuntimeError, SessionBinding};
use std::str::FromStr;
use tokio_util::sync::CancellationToken;

pub(super) async fn dispatch(
    service: &LoopService,
    invocation: &InvocationView,
    cancellation: CancellationToken,
    mut command: WireCommand,
    session_binding: &dyn SessionBinding,
) -> Result<WireResponse, RuntimeError> {
    let authority = OperationAuthority::new(invocation).ok_or(RuntimeError::NotFound)?;
    verify_session_agent(
        invocation,
        &mut command,
        session_binding,
        service.inner.services.agents.as_ref(),
    )
    .await?;
    match command {
        WireCommand::Run {
            conversation,
            agent,
            model,
            reasoning,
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
                model,
                reasoning,
                task,
                parts,
                delivery,
                wake,
                input_id.as_deref(),
            )?;
            crate::execution::prevalidate_override(
                service,
                req.agent.as_ref(),
                req.model_override.as_ref(),
                req.reasoning_override,
            )
            .map_err(failure)?;
            super::artifacts::prepare_message_artifacts(service, invocation, &req).await?;
            let outcome = service
                .run_authorized(req, cancellation, Some(authority))
                .await
                .map_err(failure)?;
            Ok(WireResponse::Outcome(project_outcome(&outcome)))
        }
        WireCommand::Submit {
            conversation,
            agent,
            model,
            reasoning,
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
                model,
                reasoning,
                task,
                parts,
                delivery,
                wake,
                input_id.as_deref(),
            )?;
            crate::execution::prevalidate_override(
                service,
                req.agent.as_ref(),
                req.model_override.as_ref(),
                req.reasoning_override,
            )
            .map_err(failure)?;
            super::artifacts::prepare_message_artifacts(service, invocation, &req).await?;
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
