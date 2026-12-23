//! `north.conversations.read`: bounded, non-destructive projection of entries.

use super::project::{Budget, project_entry};
use super::{Store, check_context, page_limit, store_error, wait};
use crate::{ConversationId, MessageEntry, ReadRequest, Sequence, StoreError};
use north_conversations_contract::{
    READ_NAME, READ_VERSION, ReadConversationInput, ReadConversationOutput, read_input_schema,
    read_output_schema,
};
use north_operation_api::{
    CapabilitySet, Idempotency, InvocationContext, InvocationMode, InvocationOutcome,
    OperationContractId, OperationDescriptor, OperationHandler, OperationSpec, ResourceKind,
    ResourceRef, RuntimeFuture, Scope, SideEffect,
};
use std::str::FromStr;
use std::sync::Arc;

pub(super) struct ReadOperation {
    pub(super) store: Arc<Store>,
    pub(super) id: OperationContractId,
}

impl OperationSpec for ReadOperation {
    type Input = ReadConversationInput;
    type Output = ReadConversationOutput;

    fn descriptor(&self) -> OperationDescriptor {
        OperationDescriptor {
            id: self.id.clone(),
            title: format!("Read a persisted conversation ({READ_NAME} {READ_VERSION})"),
            description: Some(
                "Reads one bounded page of committed entries. Text, tool arguments and tool \
                 results are projected without continuity material and shortened to the explicit \
                 wire budget; `truncated` marks shortening."
                    .to_owned(),
            ),
            input_schema: read_input_schema().into(),
            output_schema: read_output_schema().into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::ReadOnly,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::Natural,
        }
    }
}

impl OperationHandler for ReadOperation {
    fn invoke<'a>(
        &'a self,
        context: &'a InvocationContext,
        _resource: &'a ResourceRef,
        input: Self::Input,
    ) -> RuntimeFuture<'a, InvocationOutcome<Self::Output>> {
        Box::pin(async move {
            check_context(context)?;
            let conversation_id = ConversationId::from_str(&input.conversation)
                .map_err(|error| store_error(&error))?;
            let limit = page_limit(input.limit)?;
            let after = input.after.map(Sequence::new);
            let store = Arc::clone(&self.store);
            let wait = wait();
            let (stored, page_next) = tokio::task::spawn_blocking(
                move || -> Result<(Vec<MessageEntry>, Option<Sequence>), StoreError> {
                    let Some(snapshot) = store.head(conversation_id, &wait)? else {
                        return Err(StoreError::NotFound {
                            conversation: conversation_id,
                        });
                    };
                    let page = store.read(
                        ReadRequest {
                            snapshot,
                            after,
                            limit,
                        },
                        &wait,
                    )?;
                    Ok((page.entries, page.next))
                },
            )
            .await
            .map_err(|_| north_operation_api::RuntimeError::Failed {
                message: "conversation storage task failed".to_owned(),
                retryable: false,
            })?
            .map_err(|error| store_error(&error))?;
            let mut budget = Budget::new();
            let mut entries = Vec::new();
            let mut last = None;
            for entry in &stored {
                if budget.remaining() == 0 {
                    break;
                }
                let wire = project_entry(entry, &mut budget);
                last = Some(entry.sequence.get());
                entries.push(wire);
            }
            let stopped_early = entries.len() < stored.len();
            let next = if stopped_early {
                last
            } else {
                page_next.map(Sequence::get)
            };
            Ok(InvocationOutcome::Returned(ReadConversationOutput {
                conversation: conversation_id.to_string(),
                entries,
                next,
            }))
        })
    }
}
