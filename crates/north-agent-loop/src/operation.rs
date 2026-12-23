//! The loop's own RAEP operation (`north.agent-loop.execute` `0.2.0`).

mod dispatch;
mod input;
mod names;
mod project;
mod wire;
mod wire_event;

use crate::service::LoopService;
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    InvocationView, OperationContractId, OperationDescriptor, OperationError, OperationRegistrar,
    OperationSource, OperationSpec, ResourceKind, ResourceRef, RuntimeError, RuntimeFuture, Scope,
    ScopeCheck, SideEffect, StandardScope, SupervisedWork,
};
use schemars::generate::SchemaSettings;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use wire::{WireCommand, WireResponse};

fn operation_id() -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new("north.agent-loop.execute")
            .map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new("0.2.0").map_err(|_| OperationError::Unavailable)?,
    })
}

/// The loop operation as seen by the host registration capability.
pub(crate) struct AgentOperationSource {
    service: Arc<LoopService>,
    id: OperationContractId,
}

impl AgentOperationSource {
    /// Builds a source over one installed loop.
    pub(crate) fn source(
        service: Arc<LoopService>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            service,
            id: operation_id()?,
        }))
    }
}

impl OperationSource for AgentOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        registrar.register_supervised(AgentOperation {
            service: Arc::clone(&self.service),
            id: self.id.clone(),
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
}

impl OperationSpec for AgentOperation {
    type Input = WireCommand;
    type Output = WireResponse;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Execute, control, and observe the Agent Loop".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<WireCommand>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<WireResponse>()
                .into(),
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
            let response =
                dispatch::dispatch(self.service.as_ref(), &invocation, cancellation, input).await?;
            Ok(InvocationOutcome::Returned(response))
        })
    }
}
