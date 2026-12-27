//! The loop's own RAEP operation (`north.agent-loop.execute` `0.2.0`).

mod dispatch;
mod dispatch_auth;
mod dispatch_map;
mod input;
mod names;
mod project;
mod project_event;
mod wire_event;

use crate::service::LoopService;
use north_agent_loop_contract::{
    EXECUTE_NAME, EXECUTE_VERSION, WireCommand, WireResponse, execute_input_schema,
    execute_output_schema,
};
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    InvocationView, NorthDomain, OperationContractId, OperationDescriptor, OperationError,
    OperationRegistrar, OperationSource, OperationSpec, ResourceKind, ResourceRef, RuntimeError,
    RuntimeFuture, Scope, ScopeCheck, SessionBinding, SideEffect, StandardScope, SupervisedWork,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn operation_id() -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(EXECUTE_NAME).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new(EXECUTE_VERSION).map_err(|_| OperationError::Unavailable)?,
    })
}

/// The loop operation as seen by the host registration capability.
pub(crate) struct AgentOperationSource {
    service: Arc<LoopService>,
    id: OperationContractId,
    session_binding: Arc<dyn SessionBinding>,
}

impl AgentOperationSource {
    /// Builds a source over one installed loop.
    pub(crate) fn source(
        service: Arc<LoopService>,
        session_binding: Arc<dyn SessionBinding>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            service,
            id: operation_id()?,
            session_binding,
        }))
    }
}

impl OperationSource for AgentOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        registrar.register_supervised(AgentOperation {
            service: Arc::clone(&self.service),
            id: self.id.clone(),
            session_binding: Arc::clone(&self.session_binding),
        })
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        check.operation.as_ref() == Some(&self.id)
            && match (&check.scope, &check.resource) {
                (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
                (Scope::Extension(name), ResourceRef::Session(_)) => name == &self.id.name,
                _ => false,
            }
    }
}

struct AgentOperation {
    service: Arc<LoopService>,
    id: OperationContractId,
    session_binding: Arc<dyn SessionBinding>,
}

impl OperationSpec<NorthDomain> for AgentOperation {
    type Input = WireCommand;
    type Output = WireResponse;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: "Execute, control, and observe the Agent Loop".to_owned(),
            description: None,
            input_schema: execute_input_schema().into(),
            output_schema: execute_output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::Mutating,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::RequestId,
        }
    }
}

impl SupervisedWork for AgentOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        cancellation: CancellationToken,
        input: WireCommand,
    ) -> RuntimeFuture<'_, InvocationOutcome<WireResponse>> {
        Box::pin(async move {
            if !matches!(invocation.resource(), ResourceRef::Session(_)) {
                return Err(RuntimeError::NotFound);
            }
            let response = dispatch::dispatch(
                self.service.as_ref(),
                &invocation,
                cancellation,
                input,
                self.session_binding.as_ref(),
            )
            .await?;
            Ok(InvocationOutcome::Returned(response))
        })
    }
}
