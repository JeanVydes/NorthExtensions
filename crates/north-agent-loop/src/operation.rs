//! The loop's RAEP operations: `north.agent-loop.execute` (`0.3.0`),
//! read-only `north.agent-loop.query` (`0.1.0`), and
//! read-only `north.agent-loop.catalog` (`0.1.0`).

mod artifacts;
mod catalog;
mod dispatch;
mod dispatch_auth;
mod dispatch_decode;
mod dispatch_map;
mod input;
mod names;
#[cfg(test)]
mod policy_tests;
mod project;
mod project_event;

mod query;
mod wire_event;

use crate::service::LoopService;
use crate::wire_contract::{
    CATALOG_NAME, CATALOG_VERSION, EXECUTE_NAME, EXECUTE_VERSION, QUERY_NAME, QUERY_VERSION,
    WireCommand, WireResponse, execute_input_schema, execute_output_schema,
};
use catalog::CatalogOperation;
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    InvocationView, NorthDomain, OperationContractId, OperationDescriptor, OperationError,
    OperationRegistrar, OperationSource, OperationSpec, ResourceKind, ResourceRef, RuntimeError,
    RuntimeFuture, Scope, ScopeCheck, SessionBinding, SideEffect, StandardScope, SupervisedWork,
};
use query::QueryOperation;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn operation_id(name: &str, version: &str) -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(name).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new(version).map_err(|_| OperationError::Unavailable)?,
    })
}

/// The loop operations as seen by the host registration capability.
pub(crate) struct AgentOperationSource {
    service: Arc<LoopService>,
    execute_id: OperationContractId,
    query_id: OperationContractId,
    catalog_id: OperationContractId,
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
            execute_id: operation_id(EXECUTE_NAME, EXECUTE_VERSION)?,
            query_id: operation_id(QUERY_NAME, QUERY_VERSION)?,
            catalog_id: operation_id(CATALOG_NAME, CATALOG_VERSION)?,
            session_binding,
        }))
    }
}

impl OperationSource for AgentOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        registrar.register_supervised(AgentOperation {
            service: Arc::clone(&self.service),
            id: self.execute_id.clone(),
            session_binding: Arc::clone(&self.session_binding),
        })?;
        registrar.register_read_only(QueryOperation {
            service: Arc::clone(&self.service),
            id: self.query_id.clone(),
            session_binding: Arc::clone(&self.session_binding),
        })?;
        registrar.register_read_only(CatalogOperation {
            service: Arc::clone(&self.service),
            id: self.catalog_id.clone(),
            session_binding: Arc::clone(&self.session_binding),
        })
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        let Some(op) = check.operation.as_ref() else {
            return false;
        };
        if op != &self.execute_id && op != &self.query_id && op != &self.catalog_id {
            return false;
        }
        match (&check.scope, &check.resource) {
            (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
            (Scope::Extension(name), ResourceRef::Session(_)) => name == &op.name,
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
