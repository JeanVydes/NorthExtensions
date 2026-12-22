//! Committed history loading, incremental aggregate bounds, and revision-safe
//! commits.

use super::RunState;
use crate::LoopError;
use crate::coordinator::AdmittedInput;
use crate::limits::LoopLimits;
use crate::observe::ObservationEvent;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::Message;
use north_conversations::{
    AppendMessages, ConversationWriter, ItemId, MessageEvidence, MessageProvenance, MessageRef,
    NewMessage, OperationId, PageLimit, ReadRequest, Sequence, Wait,
};
use north_extension_api::ExtensionId;

/// Application provenance for records synthesized locally by this extension.
pub(super) fn loop_provenance() -> Result<MessageProvenance, LoopError> {
    ExtensionId::new("north.agent-loop")
        .map(MessageProvenance::Extension)
        .map_err(|_| LoopError::InvalidInput)
}

/// Computes serialized size of one native message for aggregate history bounds.
pub(super) fn encoded_size(message: &Message) -> Result<usize, LoopError> {
    serde_json::to_vec(message)
        .map(|bytes| bytes.len())
        .map_err(|_| LoopError::InvalidHistory)
}

/// Checks whether appending `message` stays within configured aggregate history
/// limits (`max_messages` and `max_history_bytes`).
pub(super) fn check_history_budget(
    state: &RunState,
    message: &Message,
    limits: &LoopLimits,
) -> Result<usize, LoopError> {
    if state.messages.len() >= limits.max_messages.get() {
        return Err(LoopError::HistoryLimit);
    }
    let size = encoded_size(message)?;
    let next = state
        .history_bytes
        .checked_add(size)
        .ok_or(LoopError::HistoryLimit)?;
    if next > limits.max_history_bytes.get() {
        return Err(LoopError::HistoryLimit);
    }
    Ok(size)
}

/// Loads every page of the active segment through one immutable snapshot.
pub(super) async fn load(
    service: &LoopService,
    storage: &Storage,
    input: &AdmittedInput,
    writer: ConversationWriter,
    wait: &Wait,
) -> Result<RunState, LoopError> {
    let limits = &service.inner.limits;
    let Some(snapshot) = storage.head(input.conversation, wait.clone()).await? else {
        return Err(LoopError::ConversationNotFound);
    };
    let limit = PageLimit::new(limits.page_size.get()).map_err(|_| LoopError::RequestLimit)?;
    let mut after: Option<Sequence> = None;
    let mut messages: Vec<Message> = Vec::new();
    let mut evidence = Vec::new();
    let mut items = Vec::new();
    let mut provenances = Vec::new();
    let mut history_bytes = 0_usize;
    loop {
        let page = storage
            .read(
                ReadRequest {
                    snapshot: snapshot.clone(),
                    after,
                    limit,
                },
                wait.clone(),
            )
            .await?;
        let mut last: Option<Sequence> = None;
        for entry in page.entries {
            if messages.len() >= limits.max_messages.get() {
                return Err(LoopError::HistoryLimit);
            }
            let size = encoded_size(&entry.message)?;
            history_bytes = history_bytes
                .checked_add(size)
                .ok_or(LoopError::HistoryLimit)?;
            if history_bytes > limits.max_history_bytes.get() {
                return Err(LoopError::HistoryLimit);
            }
            last = Some(entry.sequence);
            items.push(entry.reference.item_id);
            provenances.push(entry.provenance);
            evidence.push(entry.evidence);
            messages.push(entry.message);
        }
        match page.next {
            Some(next) => {
                if last.is_none() || after.is_some_and(|previous| next <= previous) {
                    return Err(LoopError::InvalidHistory);
                }
                after = Some(next);
            }
            None => break,
        }
    }
    if items.contains(&input.item) {
        return Err(LoopError::AlreadySubmitted);
    }
    Ok(RunState {
        writer: Some(writer),
        revision: snapshot.version.content_revision,
        snapshot,
        messages,
        evidence,
        item_ids: items,
        provenances,
        history_bytes,
        last_assistant: None,
        inferences: 0,
        tool_calls: 0,
        output_budget: limits.max_total_tool_output_bytes.get(),
        usage: crate::outcome::ExecutionUsage::default(),
    })
}

/// Commits an admitted interactive or authenticated external input.
pub(super) async fn commit_admitted_input(
    service: &LoopService,
    storage: &Storage,
    input: &AdmittedInput,
    state: &mut RunState,
    wait: &Wait,
    context: &RunContext,
    is_pending_steer: bool,
) -> Result<MessageRef, LoopError> {
    let size = check_history_budget(state, &input.message, &service.inner.limits)?;
    let reference = append_one(
        storage,
        state,
        input.operation,
        input.item,
        input.message.clone(),
        input.provenance.clone(),
        MessageEvidence::default(),
        size,
        wait,
        context,
    )
    .await?;
    if let Ok(mut coord) = service.inner.coordinator.lock() {
        if is_pending_steer {
            coord.complete_steer(
                input.conversation,
                input.input,
                context.execution,
                reference,
                &service.inner.limits,
            );
        } else {
            coord.mark_committed(
                input.conversation,
                input.input,
                context.execution,
                reference,
                &service.inner.limits,
            );
        }
    }
    if is_pending_steer {
        context.record.emit(ObservationEvent::PendingInputConsumed {
            input: input.input,
            reference,
        });
    }
    Ok(reference)
}

/// Commits one assistant message and returns its committed reference.
pub(super) async fn commit_assistant(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    message: Message,
    evidence: MessageEvidence,
    wait: &Wait,
    context: &RunContext,
) -> Result<MessageRef, LoopError> {
    commit_message_with(
        service,
        storage,
        state,
        message,
        MessageProvenance::Model,
        evidence,
        wait,
        context,
        true,
    )
    .await
}

/// Commits a message, its semantic provenance, and its evidence in one
/// transaction. When `enforce_budget` is `false` (bounded settlement of an
/// already-committed tool batch), the commit is permitted so committed tool
/// calls are never left open.
#[allow(
    clippy::too_many_arguments,
    reason = "commits one typed conversation record with provenance, evidence, and wait policy"
)]
pub(super) async fn commit_message_with(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    message: Message,
    provenance: MessageProvenance,
    evidence: MessageEvidence,
    wait: &Wait,
    context: &RunContext,
    enforce_budget: bool,
) -> Result<MessageRef, LoopError> {
    let size = if enforce_budget {
        check_history_budget(state, &message, &service.inner.limits)?
    } else {
        encoded_size(&message).unwrap_or(0)
    };
    append_one(
        storage,
        state,
        OperationId::generate(),
        ItemId::generate(),
        message,
        provenance,
        evidence,
        size,
        wait,
        context,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "single atomic append boundary updating in-memory state and emitting observation"
)]
async fn append_one(
    storage: &Storage,
    state: &mut RunState,
    operation_id: OperationId,
    item_id: ItemId,
    message: Message,
    provenance: MessageProvenance,
    evidence: MessageEvidence,
    size: usize,
    wait: &Wait,
    context: &RunContext,
) -> Result<MessageRef, LoopError> {
    let writer = state.writer.take().ok_or(LoopError::OutcomeUnknown)?;
    let append = AppendMessages {
        operation_id,
        expected: state.revision,
        messages: vec![NewMessage {
            evidence: evidence.clone(),
            id: item_id,
            message: message.clone(),
            provenance: provenance.clone(),
        }],
    };
    let (writer, result) = storage.append(writer, append, wait.clone()).await;
    state.writer = writer;
    let receipt = result?;
    state.revision = receipt.content_revision;
    state.history_bytes = state.history_bytes.saturating_add(size);
    state.messages.push(message);
    state.evidence.push(evidence);
    state.item_ids.push(item_id);
    state.provenances.push(provenance.clone());
    let reference = MessageRef {
        conversation_id: state.snapshot.conversation_id,
        segment_id: receipt.segment_id,
        item_id,
    };
    context.record.emit(ObservationEvent::MessageCommitted {
        reference,
        provenance,
    });
    Ok(reference)
}
