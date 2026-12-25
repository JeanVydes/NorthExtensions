//! Generic RAEP operations contributed via `north-operation-api`:
//! - `north.compaction.compact` (`Mutating`): explicit manual compaction.
//! - `north.compaction.status` (`ReadOnly`): bounded prompt-free observability.
//!
//! Both operations are fail-closed against `[compaction.authority]` in
//! `config.toml`. Note: in North's single-principal daemon, `ResourceRef::Session`
//! identifies a client attachment rather than a per-conversation tenant claim,
//! so explicit conversation/global-status grants govern access.

use crate::engine::CompactionEngine;
use crate::engine_manual::ManualOutcome;
use crate::operation_wire::safe_wire_error;
pub use north_compaction_contract::{
    CompactWireInput, CompactWireOutput, StatusWireInput, StatusWireOutput,
};
use north_conversations::ConversationId;
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    InvocationView, NorthDomain, OperationContractId, OperationDescriptor, OperationError,
    OperationRegistrar, OperationSource, OperationSpec, ResourceKind, ResourceRef, RuntimeError,
    RuntimeFuture, Scope, ScopeCheck, SideEffect, StandardScope, SupervisedWork,
};
use schemars::generate::SchemaSettings;
use std::str::FromStr;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn op_id(name: &str, version: &str) -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(name).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new(version).map_err(|_| OperationError::Unavailable)?,
    })
}

/// Generic [`OperationSource`] exposing either manual compaction or status
/// queries (one operation per `contribute()` call, matching `north-daemon`'s
/// per-contribution authorization contract) without adding compaction semantics
/// to RAEP.
pub struct CompactionOperationSource {
    engine: Arc<CompactionEngine>,
    kind: OperationKind,
    id: OperationContractId,
}

#[derive(Clone, Copy)]
enum OperationKind {
    Compact,
    Status,
}

impl CompactionOperationSource {
    /// Builds the `north.compaction.compact` operation source.
    ///
    /// # Errors
    /// Returns [`OperationError`] if the contract identifier is invalid.
    pub fn compact_source(
        engine: Arc<CompactionEngine>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            engine,
            kind: OperationKind::Compact,
            id: op_id(
                north_compaction_contract::COMPACT_NAME,
                north_compaction_contract::COMPACT_VERSION,
            )?,
        }))
    }

    /// Builds the `north.compaction.status` operation source.
    ///
    /// # Errors
    /// Returns [`OperationError`] if the contract identifier is invalid.
    pub fn status_source(
        engine: Arc<CompactionEngine>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            engine,
            kind: OperationKind::Status,
            id: op_id(
                north_compaction_contract::STATUS_NAME,
                north_compaction_contract::STATUS_VERSION,
            )?,
        }))
    }
}

impl OperationSource for CompactionOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        match self.kind {
            OperationKind::Compact => registrar.register_supervised(CompactOperation {
                engine: Arc::clone(&self.engine),
                id: self.id.clone(),
            }),
            OperationKind::Status => registrar.register_supervised(StatusOperation {
                engine: Arc::clone(&self.engine),
                id: self.id.clone(),
            }),
        }
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        if check.operation.as_ref() != Some(&self.id) {
            return false;
        }
        match (&check.scope, &check.resource) {
            (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
            (Scope::Extension(name), ResourceRef::Session(_)) => name == &self.id.name,
            _ => false,
        }
    }
}

struct CompactOperation {
    engine: Arc<CompactionEngine>,
    id: OperationContractId,
}

impl OperationSpec<NorthDomain> for CompactOperation {
    type Input = CompactWireInput;
    type Output = CompactWireOutput;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Request manual conversation context compaction".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<CompactWireInput>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<CompactWireOutput>()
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

impl SupervisedWork for CompactOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        cancellation: CancellationToken,
        input: CompactWireInput,
    ) -> RuntimeFuture<'_, InvocationOutcome<CompactWireOutput>> {
        Box::pin(async move {
            if !matches!(invocation.resource(), ResourceRef::Session(_)) {
                return Err(RuntimeError::NotFound);
            }
            let conversation = ConversationId::from_str(&input.conversation)
                .map_err(|_| RuntimeError::InvalidIdentifier)?;
            if !self
                .engine
                .config
                .authority
                .allows_conversation(conversation)
            {
                return Err(RuntimeError::Denied {
                    reason: "conversation is not authorized for manual compaction".into(),
                });
            }
            let outcome = self
                .engine
                .compact_manual(conversation, cancellation)
                .await
                .map_err(|err| RuntimeError::Failed {
                    message: safe_wire_error(&err).to_owned(),
                    retryable: matches!(
                        err,
                        crate::error::CompactionError::TimedOut
                            | crate::error::CompactionError::Conflict
                            | crate::error::CompactionError::ModelUnavailable(_)
                    ),
                })?;
            let wire = match outcome {
                ManualOutcome::Applied {
                    conversation,
                    from_segment,
                    to_segment,
                    covered_prefix_len,
                } => CompactWireOutput::Applied {
                    conversation: conversation.to_string(),
                    from_segment: from_segment.to_string(),
                    to_segment: to_segment.to_string(),
                    covered_prefix_len,
                },
                ManualOutcome::Prepared {
                    conversation,
                    successor,
                    covered_prefix_len,
                } => CompactWireOutput::Prepared {
                    conversation: conversation.to_string(),
                    successor: successor.to_string(),
                    covered_prefix_len,
                },
            };
            Ok(InvocationOutcome::Returned(wire))
        })
    }
}

struct StatusOperation {
    engine: Arc<CompactionEngine>,
    id: OperationContractId,
}

impl OperationSpec<NorthDomain> for StatusOperation {
    type Input = StatusWireInput;
    type Output = StatusWireOutput;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Read bounded compaction status and metrics".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<StatusWireInput>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<StatusWireOutput>()
                .into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::ReadOnly,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::None,
        }
    }
}

impl SupervisedWork for StatusOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        _cancellation: CancellationToken,
        _input: StatusWireInput,
    ) -> RuntimeFuture<'_, InvocationOutcome<StatusWireOutput>> {
        Box::pin(async move {
            if !matches!(invocation.resource(), ResourceRef::Session(_)) {
                return Err(RuntimeError::NotFound);
            }
            if !self.engine.config.authority.allow_global_status {
                return Err(RuntimeError::Denied {
                    reason: "global compaction status is not authorized".into(),
                });
            }
            let snap = self.engine.status();
            Ok(InvocationOutcome::Returned(StatusWireOutput {
                preparations_started: snap.preparations_started,
                candidates_ready: snap.candidates_ready,
                candidates_invalidated: snap.candidates_invalidated,
                compactions_applied: snap.compactions_applied,
                fallbacks_executed: snap.fallbacks_executed,
                failures: snap.failures,
                active_preparations: snap.active_preparations,
                retained_candidates: snap.retained_candidates,
                retained_bytes: snap.retained_bytes,
                compaction_input_tokens: snap.compaction_usage.input_tokens,
                compaction_output_tokens: snap.compaction_usage.output_tokens,
            }))
        })
    }
}
