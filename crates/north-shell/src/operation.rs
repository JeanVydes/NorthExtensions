//! Generic RAEP operations contributed by `north-shell`:
//!
//! - `north.shell.query` `0.1.0` (`SideEffect::ReadOnly`, registered via
//!   `register_read_only`) for `status`, `output`, and `list` without consuming
//!   supervisor admissions.
//! - `north.shell.jobs` `0.1.0` (`SideEffect::Mutating`, registered via
//!   `register_supervised`) for `wait`, `detach`, and `cancel`.

use crate::jobs::JobRegistry;
use crate::types::{JobAction, JobControl, JobQuery, JobResponse, ShellError};
use norte_core::Cancellation;
use north_extension_api::ServiceContract;
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationContext, InvocationMode,
    InvocationOutcome, InvocationView, OperationContractId, OperationDescriptor, OperationError,
    OperationHandler, OperationRegistrar, OperationSource, OperationSpec, ResourceKind,
    ResourceRef, RuntimeError, RuntimeFuture, Scope, ScopeCheck, SideEffect, StandardScope,
    SupervisedWork,
};
use schemars::generate::SchemaSettings;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// In-process contract matching the `north.shell.query` RAEP operation declaration.
pub(crate) struct ShellQueryContract;

impl ServiceContract for ShellQueryContract {
    type Service = dyn ShellQueryService;

    const ID: &'static str = "north.shell.query";
    const VERSION: &'static str = "0.1.0";
}

/// Read-only query service published alongside `north.shell.query`.
pub(crate) trait ShellQueryService: Send + Sync {}

/// In-process contract matching the `north.shell.jobs` RAEP operation declaration.
pub(crate) struct ShellJobsContract;

impl ServiceContract for ShellJobsContract {
    type Service = dyn ShellJobsService;

    const ID: &'static str = "north.shell.jobs";
    const VERSION: &'static str = "0.1.0";
}

/// Job-control service published alongside `north.shell.jobs`.
pub(crate) trait ShellJobsService: Send + Sync {}

impl ShellQueryService for JobRegistry {}
impl ShellJobsService for JobRegistry {}

fn contract_id(name: &str) -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(name).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new("0.1.0").map_err(|_| OperationError::Unavailable)?,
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
        id: contract_id("north.shell.query")?,
    }))
}

pub(crate) fn jobs_source(
    registry: Arc<JobRegistry>,
) -> Result<Arc<dyn OperationSource>, OperationError> {
    Ok(Arc::new(JobsOperationSource {
        registry,
        id: contract_id("north.shell.jobs")?,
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
        registrar.register_supervised(ShellJobsOperation {
            registry: Arc::clone(&self.registry),
            id: self.id.clone(),
        })
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        authorize_session_op(&self.id, check)
    }
}

struct ShellQueryOperation {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

impl OperationSpec for ShellQueryOperation {
    type Input = JobQuery;
    type Output = JobResponse;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Query supervised shell jobs".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<JobQuery>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<JobResponse>()
                .into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::ReadOnly,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::Natural,
        }
    }
}

impl OperationHandler for ShellQueryOperation {
    fn invoke<'a>(
        &'a self,
        _context: &'a InvocationContext,
        resource: &'a ResourceRef,
        input: JobQuery,
    ) -> RuntimeFuture<'a, InvocationOutcome<JobResponse>> {
        Box::pin(async move {
            if !matches!(resource, ResourceRef::Session(_)) {
                return Err(RuntimeError::NotFound);
            }
            let action = match input {
                JobQuery::Status { job_id } => JobAction::Status { job_id },
                JobQuery::Output { job_id } => JobAction::Output { job_id },
                JobQuery::List { limit } => JobAction::List { limit },
            };
            let cancel = Cancellation::new();
            let response = self
                .registry
                .handle_action(None, &cancel, action)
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

impl OperationSpec for ShellJobsOperation {
    type Input = JobControl;
    type Output = JobResponse;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Control supervised shell jobs".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<JobControl>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<JobResponse>()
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

impl SupervisedWork for ShellJobsOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        cancellation: CancellationToken,
        input: JobControl,
    ) -> RuntimeFuture<'_, InvocationOutcome<JobResponse>> {
        Box::pin(async move {
            if !matches!(invocation.resource(), ResourceRef::Session(_)) {
                return Err(RuntimeError::NotFound);
            }
            let action = match input {
                JobControl::Wait { job_id, timeout_ms } => JobAction::Wait { job_id, timeout_ms },
                JobControl::Detach { job_id } => JobAction::Detach { job_id },
                JobControl::Cancel { job_id } => JobAction::Cancel { job_id },
            };
            let cancel = Cancellation::from(cancellation);
            let response = self
                .registry
                .handle_action(None, &cancel, action)
                .await
                .map_err(|err| map_error(&err))?;
            Ok(InvocationOutcome::Returned(response))
        })
    }
}

fn map_error(error: &ShellError) -> RuntimeError {
    match error {
        ShellError::InvalidJobId => RuntimeError::InvalidIdentifier,
        ShellError::NotFound => RuntimeError::NotFound,
        ShellError::Capacity => RuntimeError::Conflict {
            reason: "capacity".to_owned(),
        },
        ShellError::BackgroundDisabled => RuntimeError::Denied {
            reason: "background_disabled".to_owned(),
        },
        ShellError::ShuttingDown | ShellError::Internal => RuntimeError::Failed {
            message: error.to_string(),
            retryable: false,
        },
        ShellError::TimedOut | ShellError::Cancelled => RuntimeError::Failed {
            message: error.to_string(),
            retryable: true,
        },
    }
}
