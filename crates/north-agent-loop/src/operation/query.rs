//! Read-only RAEP operation `north.agent-loop.query` (`0.1.0`).

use super::dispatch_map::failure;
use super::project::project_page;
use crate::service::{LoopService, OperationAuthority};
use crate::wire_contract::{
    WireQueryCommand, WireResponse, query_input_schema, query_output_schema,
};
use crate::{LoopExecutionId, ObservationCursor, ObserveRequest};
use north_conversations::ConversationId;
use north_operation_api::{
    CapabilitySet, Idempotency, InvocationContext, InvocationMode, InvocationOutcome,
    InvocationView, NorthDomain, OperationContractId, OperationDescriptor, OperationHandler,
    OperationSpec, ResourceKind, ResourceRef, RuntimeError, RuntimeFuture, Scope, SessionBinding,
    SideEffect,
};

use std::str::FromStr;
use std::sync::Arc;

pub(super) struct QueryOperation {
    pub(super) service: Arc<LoopService>,
    pub(super) id: OperationContractId,
    pub(super) session_binding: Arc<dyn SessionBinding>,
}

impl OperationSpec<NorthDomain> for QueryOperation {
    type Input = WireQueryCommand;
    type Output = WireResponse;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: "Observe executions and query active conversation state".to_owned(),
            description: None,
            input_schema: query_input_schema().into(),
            output_schema: query_output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::ReadOnly,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::Natural,
        }
    }
}

impl OperationHandler<NorthDomain> for QueryOperation {
    fn invoke<'a>(
        &'a self,
        context: &'a InvocationContext,
        resource: &'a ResourceRef,
        input: WireQueryCommand,
    ) -> RuntimeFuture<'a, InvocationOutcome<WireResponse>> {
        Box::pin(async move {
            let invocation = InvocationView::from_context(context);
            let ResourceRef::Session(session) = resource else {
                return Err(RuntimeError::NotFound);
            };
            let _policy = self
                .session_binding
                .session_agent_policy(invocation.principal(), session)
                .await?
                .ok_or_else(|| RuntimeError::Denied {
                    reason: "session does not permit agent queries".to_owned(),
                })?;
            let authority = OperationAuthority::new(&invocation).ok_or(RuntimeError::NotFound)?;
            let response = match input {
                WireQueryCommand::Observe {
                    execution,
                    after,
                    limit,
                } => {
                    let exec = LoopExecutionId::from_str(&execution)
                        .map_err(|_| RuntimeError::InvalidIdentifier)?;
                    let page = self
                        .service
                        .observe_authorized(
                            ObserveRequest {
                                execution: exec,
                                after: after.map(ObservationCursor::new),
                                limit: limit.unwrap_or(64),
                            },
                            &authority,
                        )
                        .map_err(failure)?;
                    WireResponse::Observation(project_page(&page))
                }
                WireQueryCommand::Active { conversation } => {
                    let conv = ConversationId::from_str(&conversation)
                        .map_err(|_| RuntimeError::InvalidIdentifier)?;
                    let active = self
                        .service
                        .active_authorized(conv, &authority)
                        .map_err(failure)?;
                    WireResponse::Active {
                        execution: active.map(|id| id.to_string()),
                    }
                }
            };
            Ok(InvocationOutcome::Returned(response))
        })
    }
}
