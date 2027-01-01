//! Generic RAEP operations contributed by `north-shell`:
//!
//! - `north.shell.query` `0.1.0` (`SideEffect::ReadOnly`, registered via
//!   `register_read_only`) for `status`, `output`, and `list` without consuming
//!   supervisor admissions.
//! - `north.shell.jobs` `0.1.0` (`SideEffect::Mutating`, registered via
//!   `register_retained`, 64 KiB / 60s) for `wait`, `detach`, and `cancel`.

#[path = "operation_map.rs"]
mod map;

use crate::contract::{
    JOBS_NAME, JOBS_VERSION, JobControl, JobQuery, JobResponse, QUERY_NAME, QUERY_VERSION,
    jobs_input_schema, output_schema, query_input_schema,
};
use crate::jobs::JobRegistry;
use map::{map_control, map_error, map_query};
use norte_core::Cancellation;
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationContext, InvocationMode,
    InvocationOutcome, InvocationView, NorthDomain, OperationContractId, OperationDescriptor,
    OperationError, OperationHandler, OperationRegistrar, OperationSource, OperationSpec,
    ResourceKind, ResourceRef, RetentionSpec, RuntimeError, RuntimeFuture, Scope, ScopeCheck,
    SideEffect, StandardScope, SupervisedWork,
};
use north_tools::context_scope::ToolSessionScope;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn scope_from_auth(
    subject: &str,
    tenant: Option<String>,
    resource: &ResourceRef,
) -> Result<ToolSessionScope, RuntimeError> {
    let ResourceRef::Session(session) = resource else {
        return Err(RuntimeError::NotFound);
    };
    Ok(ToolSessionScope {
        subject: subject.to_owned(),
        tenant,
        session: session.as_str().to_owned(),
    })
}

fn contract_id(name: &str, version: &str) -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(name).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new(version).map_err(|_| OperationError::Unavailable)?,
    })
}

/// Source contributing `north.shell.query` (`SideEffect::ReadOnly`).
pub(crate) struct QueryOperationSource {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

/// Source contributing `north.shell.jobs` (`SideEffect::Mutating`).
pub(crate) struct JobsOperationSource {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

pub(crate) fn query_source(
    registry: Arc<JobRegistry>,
) -> Result<Arc<dyn OperationSource>, OperationError> {
    Ok(Arc::new(QueryOperationSource {
        registry,
        id: contract_id(QUERY_NAME, QUERY_VERSION)?,
    }))
}

pub(crate) fn jobs_source(
    registry: Arc<JobRegistry>,
) -> Result<Arc<dyn OperationSource>, OperationError> {
    Ok(Arc::new(JobsOperationSource {
        registry,
        id: contract_id(JOBS_NAME, JOBS_VERSION)?,
    }))
}

fn authorize_session_op(expected: &OperationContractId, check: &ScopeCheck) -> bool {
    check.operation.as_ref() == Some(expected)
        && match (&check.scope, &check.resource) {
            (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
            (Scope::Extension(name), ResourceRef::Session(_)) => name == &expected.name,
            _ => false,
        }
}

impl OperationSource for QueryOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        registrar.register_read_only(ShellQueryOperation {
            registry: Arc::clone(&self.registry),
            id: self.id.clone(),
        })
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        authorize_session_op(&self.id, check)
    }
}

impl OperationSource for JobsOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        let policy = RetentionSpec {
            max_bytes: NonZeroUsize::new(64 * 1024).ok_or(OperationError::Unavailable)?,
            ttl_millis: NonZeroU64::new(60_000).ok_or(OperationError::Unavailable)?,
        };
        registrar.register_retained(
            ShellJobsOperation {
                registry: Arc::clone(&self.registry),
                id: self.id.clone(),
            },
            policy,
        )
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        authorize_session_op(&self.id, check)
    }
}

struct ShellQueryOperation {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

impl OperationSpec<NorthDomain> for ShellQueryOperation {
    type Input = JobQuery;
    type Output = JobResponse;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: "Query supervised shell jobs".to_owned(),
            description: None,
            input_schema: query_input_schema().into(),
            output_schema: output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::ReadOnly,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::Natural,
        }
    }
}

impl OperationHandler<NorthDomain> for ShellQueryOperation {
    fn invoke<'a>(
        &'a self,
        context: &'a InvocationContext,
        resource: &'a ResourceRef,
        input: JobQuery,
    ) -> RuntimeFuture<'a, InvocationOutcome<JobResponse>> {
        Box::pin(async move {
            let principal = context.principal();
            let tenant = principal.tenant.as_ref().map(|t| t.as_str().to_owned());
            let scope = scope_from_auth(principal.subject.as_str(), tenant, resource)?;
            let action = map_query(&input);
            let cancel = Cancellation::new();
            let response = self
                .registry
                .handle_action(Some(&scope), None, &cancel, action)
                .await
                .map_err(|err| map_error(&err))?;
            Ok(InvocationOutcome::Returned(response))
        })
    }
}

struct ShellJobsOperation {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

impl OperationSpec<NorthDomain> for ShellJobsOperation {
    type Input = JobControl;
    type Output = JobResponse;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: "Control supervised shell jobs".to_owned(),
            description: None,
            input_schema: jobs_input_schema().into(),
            output_schema: output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::Mutating,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::RequestId,
        }
    }
}

impl SupervisedWork for ShellJobsOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        cancellation: CancellationToken,
        input: JobControl,
    ) -> RuntimeFuture<'_, InvocationOutcome<JobResponse>> {
        Box::pin(async move {
            let principal = invocation.principal();
            let tenant = principal.tenant.as_ref().map(|t| t.as_str().to_owned());
            let scope = scope_from_auth(principal.subject.as_str(), tenant, invocation.resource())?;
            let action = map_control(input);
            let cancel = Cancellation::from(cancellation);
            let response = self
                .registry
                .handle_action(Some(&scope), None, &cancel, action)
                .await
                .map_err(|err| map_error(&err))?;
            Ok(InvocationOutcome::Returned(response))
        })
    }
}
