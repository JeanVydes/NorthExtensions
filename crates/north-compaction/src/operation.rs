//! Generic RAEP operations contributed via `north-operation-api`:
//! - `north.compaction.compact` (`Mutating`): explicit manual compaction.
//! - `north.compaction.status` (`ReadOnly`): bounded prompt-free observability.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use crate::engine::CompactionEngine;
use crate::engine_manual::ManualOutcome;
use north_conversations::ConversationId;
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    InvocationView, OperationContractId, OperationDescriptor, OperationError, OperationRegistrar,
    OperationSource, OperationSpec, ResourceKind, ResourceRef, RuntimeError, RuntimeFuture, Scope,
    ScopeCheck, SideEffect, StandardScope, SupervisedWork,
};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn op_id(name: &str) -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(name).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new("0.1.0").map_err(|_| OperationError::Unavailable)?,
    })
}

/// Generic [`OperationSource`] exposing manual compaction and status queries
/// without adding compaction semantics to RAEP.
pub struct CompactionOperationSource {
    engine: Arc<CompactionEngine>,
    compact_id: OperationContractId,
    status_id: OperationContractId,
}

impl CompactionOperationSource {
    /// Builds the operation source for one installed [`CompactionEngine`].
    ///
    /// # Errors
    /// Returns [`OperationError`] if contract identifiers are invalid.
    pub fn source(
        engine: Arc<CompactionEngine>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            engine,
            compact_id: op_id("north.compaction.compact")?,
            status_id: op_id("north.compaction.status")?,
        }))
    }
}

impl OperationSource for CompactionOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        registrar.register_supervised(CompactOperation {
            engine: Arc::clone(&self.engine),
            id: self.compact_id.clone(),
        })?;
        registrar.register_supervised(StatusOperation {
            engine: Arc::clone(&self.engine),
            id: self.status_id.clone(),
        })
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        let Some(op) = check.operation.as_ref() else {
            return false;
        };
        if op != &self.compact_id && op != &self.status_id {
            return false;
        }
        match (&check.scope, &check.resource) {
            (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
            (Scope::Extension(name), ResourceRef::Session(_)) => name == &op.name,
            _ => false,
        }
    }
}

/// Wire request for `north.compaction.compact`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompactWireInput {
    conversation: String,
}

/// Wire response for `north.compaction.compact`.
#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CompactWireOutput {
    /// Transition committed atomically on an idle conversation.
    Applied {
        /// Target conversation identifier.
        conversation: String,
        /// Predecessor segment identifier.
        from_segment: String,
        /// Newly committed successor segment identifier.
        to_segment: String,
        /// Number of leading messages replaced.
        covered_prefix_len: usize,
    },
    /// Conversation writer is busy; validated candidate is queued for next turn boundary.
    Prepared {
        /// Target conversation identifier.
        conversation: String,
        /// Pre-allocated successor segment identifier.
        successor: String,
        /// Number of leading messages covered.
        covered_prefix_len: usize,
    },
}

/// Wire request for `north.compaction.status`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusWireInput {}

/// Prompt-free wire response for `north.compaction.status`.
#[derive(Serialize, JsonSchema)]
pub struct StatusWireOutput {
    preparations_started: u64,
    candidates_ready: u64,
    candidates_invalidated: u64,
    compactions_applied: u64,
    fallbacks_executed: u64,
    failures: u64,
    active_preparations: usize,
    retained_candidates: usize,
    retained_bytes: usize,
    compaction_input_tokens: Option<u64>,
    compaction_output_tokens: Option<u64>,
}

struct CompactOperation {
    engine: Arc<CompactionEngine>,
    id: OperationContractId,
}

impl OperationSpec for CompactOperation {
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
            let outcome = self
                .engine
                .compact_manual(conversation, cancellation)
                .await
                .map_err(|err| RuntimeError::Failed {
                    message: err.to_string(),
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

impl OperationSpec for StatusOperation {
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
