//! Generic RAEP operation (`north.shell.jobs` `0.1.0`) for inspecting,
//! waiting on, hot-detaching, cancelling, and listing shell jobs owned by the
//! single-principal daemon host.

use crate::jobs::JobRegistry;
use crate::types::{JobAction, JobResponse, ShellError};
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    InvocationView, OperationContractId, OperationDescriptor, OperationError, OperationRegistrar,
    OperationSource, OperationSpec, ResourceKind, ResourceRef, RetentionSpec, RuntimeError,
    RuntimeFuture, Scope, ScopeCheck, SideEffect, StandardScope, SupervisedWork,
};
use schemars::generate::SchemaSettings;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn operation_id() -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new("north.shell.jobs").map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new("0.1.0").map_err(|_| OperationError::Unavailable)?,
    })
}

/// Source contributing `north.shell.jobs` through the host operation registry.
pub(crate) struct ShellOperationSource {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

impl ShellOperationSource {
    /// Builds an operation source backed by one [`JobRegistry`].
    pub(crate) fn source(
        registry: Arc<JobRegistry>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            registry,
            id: operation_id()?,
        }))
    }
}

impl OperationSource for ShellOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        let policy = RetentionSpec {
            max_bytes: NonZeroUsize::new(64 * 1024).ok_or(OperationError::Unavailable)?,
            ttl_millis: NonZeroU64::new(60_000).ok_or(OperationError::Unavailable)?,
        };
        registrar.register_retained(
            ShellOperation {
                registry: Arc::clone(&self.registry),
                id: self.id.clone(),
            },
            policy,
        )
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        check.operation.as_ref() == Some(&self.id)
            && matches!(
                (&check.scope, &check.resource),
                (
                    Scope::Standard(StandardScope::Discover) | Scope::Extension(_),
                    ResourceRef::Server
                )
            )
            && match &check.scope {
                Scope::Extension(name) => name == &self.id.name,
                Scope::Standard(StandardScope::Discover) => true,
                Scope::Standard(_) => false,
            }
    }
}

struct ShellOperation {
    registry: Arc<JobRegistry>,
    id: OperationContractId,
}

impl OperationSpec for ShellOperation {
    type Input = JobAction;
    type Output = JobResponse;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Inspect and control supervised shell jobs".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<JobAction>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<JobResponse>()
                .into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Server],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::Mutating,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::RequestId,
        }
    }
}

impl SupervisedWork for ShellOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        cancellation: CancellationToken,
        input: JobAction,
    ) -> RuntimeFuture<'_, InvocationOutcome<JobResponse>> {
        Box::pin(async move {
            if !matches!(invocation.resource(), ResourceRef::Server) {
                return Err(RuntimeError::NotFound);
            }
            let response = tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    return Err(RuntimeError::Failed {
                        message: "operation cancelled".to_owned(),
                        retryable: true,
                    });
                }
                res = self.registry.handle_action(None, input) => res.map_err(|err| map_error(&err))?,
            };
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
        ShellError::TimedOut => RuntimeError::Failed {
            message: error.to_string(),
            retryable: true,
        },
    }
}
