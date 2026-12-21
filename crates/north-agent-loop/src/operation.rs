#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

//! The loop's own RAEP operation.
//!
//! The host owns the registry, execution identity, admission and result
//! delivery. This adapter validates its wire boundary, converts it into the
//! native [`RunRequest`] and delegates to the installed loop service.

use crate::{AgentLoop, RunOutcome, RunRequest, RunTermination};
use norte_core::Message;
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, OperationId};
use north_operation_api::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationContext, InvocationMode,
    InvocationOutcome, OperationContractId, OperationDescriptor, OperationError, OperationHandler,
    OperationRegistrar, OperationSource, OperationSpec, ResourceKind, ResourceRef, RuntimeError,
    RuntimeFuture, Scope, ScopeCheck, SideEffect, StandardScope,
};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::str::FromStr;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Canonical operation identity of the loop.
fn operation_id() -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new("north.agent-loop.execute")
            .map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new("0.1.0").map_err(|_| OperationError::Unavailable)?,
    })
}

/// The loop operation as seen by the host registration capability.
pub(crate) struct AgentOperationSource {
    service: Arc<dyn AgentLoop>,
    id: OperationContractId,
}

impl AgentOperationSource {
    /// Builds a source over one installed loop.
    pub(crate) fn source(
        service: Arc<dyn AgentLoop>,
    ) -> Result<Arc<dyn OperationSource>, OperationError> {
        Ok(Arc::new(Self {
            service,
            id: operation_id()?,
        }))
    }
}

impl OperationSource for AgentOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        registrar.register(AgentOperation {
            service: Arc::clone(&self.service),
            id: self.id.clone(),
            behavior: registrar.behavior(),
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

/// One installed loop exposed as a host operation.
struct AgentOperation {
    service: Arc<dyn AgentLoop>,
    id: OperationContractId,
    behavior: north_operation_api::Behavior,
}

/// Bounded wire input of the operation.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Turn {
    /// Existing conversation UUID.
    conversation: String,
    /// Optional agent identity; absence selects the registry default.
    #[serde(default)]
    agent: Option<String>,
    /// One user text turn.
    task: String,
}

/// Content-free wire result. The committed conversation is authoritative.
#[derive(Serialize, JsonSchema)]
struct Outcome {
    conversation: String,
    revision: u64,
    last_assistant: Option<Reference>,
    termination: Termination,
    inferences: u32,
    tool_calls: u32,
}

#[derive(Serialize, JsonSchema)]
struct Reference {
    conversation: String,
    segment: String,
    item: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum Termination {
    Completed,
    OutputLimit,
    Refused,
    ContentFiltered,
    InferenceLimit,
    ToolCallLimit,
    DeadlineExceeded,
    Cancelled,
    Interrupted,
}

impl From<RunTermination> for Termination {
    fn from(value: RunTermination) -> Self {
        match value {
            RunTermination::Completed => Self::Completed,
            RunTermination::OutputLimit => Self::OutputLimit,
            RunTermination::Refused => Self::Refused,
            RunTermination::ContentFiltered => Self::ContentFiltered,
            RunTermination::InferenceLimit => Self::InferenceLimit,
            RunTermination::ToolCallLimit => Self::ToolCallLimit,
            RunTermination::DeadlineExceeded => Self::DeadlineExceeded,
            RunTermination::Cancelled => Self::Cancelled,
            RunTermination::Interrupted => Self::Interrupted,
        }
    }
}

impl OperationSpec for AgentOperation {
    type Input = Turn;
    type Output = Outcome;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Run a bounded agent turn".to_owned(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<Turn>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<Outcome>()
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

impl OperationHandler for AgentOperation {
    fn invoke<'a>(
        &'a self,
        context: &'a InvocationContext,
        resource: &'a ResourceRef,
        input: Turn,
    ) -> RuntimeFuture<'a, InvocationOutcome<Outcome>> {
        Box::pin(async move {
            // The RAEP session is authenticated by the host and checked
            // against the owner-scoped store at behavior admission. The
            // Conversations store has no per-conversation principal: its
            // instance is owner-scoped and the writer is the authoritative
            // serialization boundary, so this operation cannot grant more
            // conversation authority than the deployment already gives every
            // session of its owner. The admission fingerprint commits the
            // exact request, including the selected conversation.
            if !matches!(resource, ResourceRef::Session(_)) {
                return Err(RuntimeError::NotFound);
            }
            let request = request(input, context)?;
            let cancellation = CancellationToken::new();
            let service = Arc::clone(&self.service);
            let stop = cancellation.clone();
            let outcome = self
                .behavior
                .admit(context, cancellation, async move {
                    service.run(request, stop).await
                })
                .await?;
            let outcome = outcome.map_err(failure)?;
            Ok(InvocationOutcome::Returned(project(&outcome)))
        })
    }
}

/// Validates the wire task and converts it into the native request.
fn request(input: Turn, context: &InvocationContext) -> Result<RunRequest, RuntimeError> {
    if input.task.is_empty() || input.task.len() > 4096 || input.task.trim().is_empty() {
        return Err(RuntimeError::InvalidIdentifier);
    }
    let conversation = ConversationId::from_str(&input.conversation)
        .map_err(|_| RuntimeError::InvalidIdentifier)?;
    let agent = input
        .agent
        .as_deref()
        .map(AgentId::new)
        .transpose()
        .map_err(|_| RuntimeError::InvalidIdentifier)?;
    Ok(RunRequest {
        conversation,
        agent,
        operation: OperationId::from_uuid(identity(context, b"north.agent-loop.operation/v1"))
            .map_err(|_| RuntimeError::InvalidIdentifier)?,
        item: ItemId::from_uuid(identity(context, b"north.agent-loop.item/v1"))
            .map_err(|_| RuntimeError::InvalidIdentifier)?,
        message: Message::user(input.task),
    })
}

/// Stable version-7 UUID derived from the caller's invocation identity.
fn identity(context: &InvocationContext, domain: &[u8]) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(context.invocation().as_str().as_bytes());
    let digest = hash.finalize();
    let mut bytes = [0_u8; 16];
    if let Some(head) = digest.get(..16) {
        for (target, source) in bytes.iter_mut().zip(head) {
            *target = *source;
        }
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        match index {
            6 => *byte = (*byte & 0x0f) | 0x70,
            8 => *byte = (*byte & 0x3f) | 0x80,
            _ => {}
        }
    }
    Uuid::from_bytes(bytes)
}

fn project(outcome: &RunOutcome) -> Outcome {
    Outcome {
        conversation: outcome.conversation.to_string(),
        revision: outcome.revision.get(),
        last_assistant: outcome.last_assistant.map(|reference| Reference {
            conversation: reference.conversation_id.to_string(),
            segment: reference.segment_id.to_string(),
            item: reference.item_id.to_string(),
        }),
        termination: outcome.termination.into(),
        inferences: outcome.inferences,
        tool_calls: outcome.tool_calls,
    }
}

/// Maps a typed loop failure to the protocol's safe error classes.
fn failure(error: crate::LoopError) -> RuntimeError {
    use crate::LoopError;
    match error {
        LoopError::UnknownAgent | LoopError::ConversationNotFound => RuntimeError::NotFound,
        LoopError::OutcomeUnknown => RuntimeError::OutcomeUnknown {
            message: "the agent loop outcome is unknown".to_owned(),
        },
        other => RuntimeError::Failed {
            message: other.to_string(),
            retryable: false,
        },
    }
}
