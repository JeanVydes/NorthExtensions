//! Committed history loading and revision-safe commits.

use super::RunState;
use crate::LoopError;
use crate::RunRequest;
use crate::persistence::Storage;
use crate::service::LoopService;
use norte_core::Message;
use north_conversations::{
    AppendMessages, ConversationWriter, MessageProvenance, MessageRef, NewMessage, PageLimit,
    ReadRequest, Sequence, Wait,
};
use north_extension_api::ExtensionId;

/// Application provenance for records synthesized locally by this extension.
pub(super) fn loop_provenance() -> Result<MessageProvenance, LoopError> {
    ExtensionId::new("north.agent-loop")
        .map(MessageProvenance::Extension)
        .map_err(|_| LoopError::InvalidInput)
}

/// Loads every page of the active segment through one immutable snapshot.
pub(super) async fn load(
    service: &LoopService,
    storage: &Storage,
    request: &RunRequest,
    writer: ConversationWriter,
    wait: &Wait,
    _context: &crate::service::RunContext,
) -> Result<RunState, LoopError> {
    let limits = &service.inner.limits;
    let Some(snapshot) = storage.head(request.conversation, wait.clone()).await? else {
        return Err(LoopError::ConversationNotFound);
    };
    let limit = PageLimit::new(limits.page_size.get()).map_err(|_| LoopError::RequestLimit)?;
    let mut after: Option<Sequence> = None;
    let mut messages: Vec<Message> = Vec::new();
    let mut evidence = Vec::new();
    let mut items = Vec::new();
    let mut bytes = 0_usize;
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
            let size = serde_json::to_vec(&entry.message)
                .map_err(|_| LoopError::InvalidHistory)?
                .len();
            bytes = bytes.checked_add(size).ok_or(LoopError::HistoryLimit)?;
            if bytes > limits.max_history_bytes.get() {
                return Err(LoopError::HistoryLimit);
            }
            last = Some(entry.sequence);
            items.push(entry.reference.item_id);
            evidence.push(entry.evidence);
            messages.push(entry.message);
        }
        match page.next {
            Some(next) => {
                // The resume token is inclusive of the last returned entry, so
                // progress means it advances beyond the previous token.
                if last.is_none() || after.is_some_and(|previous| next <= previous) {
                    return Err(LoopError::InvalidHistory);
                }
                after = Some(next);
            }
            None => break,
        }
    }
    if items.contains(&request.item) {
        return Err(LoopError::AlreadySubmitted);
    }
    Ok(RunState {
        writer: Some(writer),
        revision: snapshot.version.content_revision,
        snapshot,
        messages,
        evidence,
        last_assistant: None,
        inferences: 0,
        tool_calls: 0,
        output_budget: limits.max_total_tool_output_bytes.get(),
    })
}

/// Commits the initial user message before its inference.
pub(super) async fn commit_user(
    storage: &Storage,
    request: &RunRequest,
    state: &mut RunState,
    wait: &Wait,
) -> Result<(), LoopError> {
    let message = request.message.clone();
    let writer = state.writer.take().ok_or(LoopError::OutcomeUnknown)?;
    let append = AppendMessages {
        operation_id: request.operation,
        expected: state.revision,
        messages: vec![NewMessage {
            evidence: north_conversations::MessageEvidence::default(),
            id: request.item,
            message: message.clone(),
            provenance: MessageProvenance::User,
        }],
    };
    let (writer, result) = storage.append(writer, append, wait.clone()).await;
    state.writer = writer;
    let receipt = result?;
    state.revision = receipt.content_revision;
    state.messages.push(message);
    state
        .evidence
        .push(north_conversations::MessageEvidence::default());
    Ok(())
}

/// Commits one assistant message and returns its committed reference.
pub(super) async fn commit_assistant(
    storage: &Storage,
    state: &mut RunState,
    message: Message,
    evidence: north_conversations::MessageEvidence,
    wait: &Wait,
) -> Result<MessageRef, LoopError> {
    commit_message_with(
        storage,
        state,
        message,
        MessageProvenance::Model,
        evidence,
        wait,
    )
    .await
}

/// Commits a message, its semantic provenance, and its evidence in one transaction.
pub(super) async fn commit_message_with(
    storage: &Storage,
    state: &mut RunState,
    message: Message,
    provenance: MessageProvenance,
    evidence: north_conversations::MessageEvidence,
    wait: &Wait,
) -> Result<MessageRef, LoopError> {
    let writer = state.writer.take().ok_or(LoopError::OutcomeUnknown)?;
    let item = north_conversations::ItemId::generate();
    let append = AppendMessages {
        operation_id: north_conversations::OperationId::generate(),
        expected: state.revision,
        messages: vec![NewMessage {
            evidence: evidence.clone(),
            id: item,
            message: message.clone(),
            provenance,
        }],
    };
    let (writer, result) = storage.append(writer, append, wait.clone()).await;
    state.writer = writer;
    let receipt = result?;
    state.revision = receipt.content_revision;
    state.messages.push(message);
    state.evidence.push(evidence);
    Ok(MessageRef {
        conversation_id: state.snapshot.conversation_id,
        segment_id: receipt.segment_id,
        item_id: item,
    })
}
