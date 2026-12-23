//! `north.conversations.create`: idempotent, bounded empty-conversation creation.

use super::{Store, check_invocation, derive_uuid, store_error, wait};
use crate::{ConversationId, ConversationName, CreateConversation, OperationId};
use north_conversations_contract::{
    CREATE_NAME, CREATE_VERSION, CreateConversationInput, CreateConversationOutput,
    create_input_schema, create_output_schema,
};
use north_operation_api::{
    CapabilitySet, Idempotency, InvocationMode, InvocationOutcome, InvocationView,
    OperationContractId, OperationDescriptor, OperationSpec, ResourceKind, RuntimeError,
    RuntimeFuture, Scope, SideEffect, SupervisedWork,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(super) struct CreateOperation {
    pub(super) store: Arc<Store>,
    pub(super) id: OperationContractId,
}

impl OperationSpec for CreateOperation {
    type Input = CreateConversationInput;
    type Output = CreateConversationOutput;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: format!("Create a persisted conversation ({CREATE_NAME} {CREATE_VERSION})"),
            description: Some(
                "Creates one empty conversation. Exact retries with the same RAEP invocation \
                 reuse its identity; conflicting content under that identity is rejected."
                    .to_owned(),
            ),
            input_schema: create_input_schema().into(),
            output_schema: create_output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::Mutating,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::RequestId,
        }
    }
}

impl SupervisedWork for CreateOperation {
    fn execute(
        &self,
        invocation: InvocationView,
        cancellation: CancellationToken,
        input: CreateConversationInput,
    ) -> RuntimeFuture<'_, InvocationOutcome<CreateConversationOutput>> {
        Box::pin(async move {
            check_invocation(&invocation)?;
            if cancellation.is_cancelled() {
                return Err(RuntimeError::Failed {
                    message: "conversation operation was cancelled".to_owned(),
                    retryable: false,
                });
            }
            let name = ConversationName::new(input.name).map_err(|error| store_error(&error))?;
            // Deterministic identities derived from the exact RAEP invocation:
            // an exact retry addresses the same conversation and logical
            // operation, so the store returns its original receipt or reports a
            // conflict instead of creating a duplicate.
            let seed = invocation.invocation().as_str();
            let conversation = ConversationId::from_uuid(derive_uuid(
                b"north.conversations.create.conversation/v1",
                seed,
            ))
            .map_err(|error| store_error(&error))?;
            let operation = OperationId::from_uuid(derive_uuid(
                b"north.conversations.create.operation/v1",
                seed,
            ))
            .map_err(|error| store_error(&error))?;
            let request = CreateConversation {
                id: conversation,
                operation_id: operation,
                name: name.clone(),
                messages: Vec::new(),
            };
            let store = Arc::clone(&self.store);
            let wait = wait();
            tokio::task::spawn_blocking(move || store.create(request, &wait))
                .await
                .map_err(|_| RuntimeError::Failed {
                    message: "conversation storage task failed".to_owned(),
                    retryable: false,
                })?
                .map_err(|error| store_error(&error))?;
            Ok(InvocationOutcome::Returned(CreateConversationOutput {
                conversation: conversation.to_string(),
                name: name.as_str().to_owned(),
            }))
        })
    }
}
