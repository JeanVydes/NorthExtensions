//! Owned conversational execution with linearized terminal boundary, steering
//! consumption, bounded settlement, and fair permit handoff.

pub(crate) mod artifacts;
mod compaction;
mod compaction_validate;
mod context_budget;
mod hard_bounds;
mod history;
mod history_budget;
mod inference;
mod recovery;
mod resolve;
pub(crate) use resolve::{effort_name, prevalidate_override};
mod settlement;
mod tool_authority;
mod tool_error;
mod tool_progress;
mod tools;
mod turn;

use crate::LoopError;
use crate::coordinator::{AdmittedInput, Dispatch, SteerBoundary};
use crate::outcome::{ExecutionPhase, ExecutionUsage, RunOutcome, RunTermination};
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::Message;
use north_conversations::{
    ContentRevision, ConversationSnapshot, ConversationWriter, ItemId, MessageEvidence,
    MessageProvenance, MessageRef, Wait,
};
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

/// Execution-local projection of the committed conversation.
pub(crate) struct RunState {
    pub(crate) writer: Option<ConversationWriter>,
    pub(crate) snapshot: ConversationSnapshot,
    pub(crate) revision: ContentRevision,
    pub(crate) messages: Vec<Message>,
    pub(crate) evidence: Vec<MessageEvidence>,
    pub(crate) item_ids: Vec<ItemId>,
    pub(crate) provenances: Vec<MessageProvenance>,
    pub(crate) history_bytes: usize,
    pub(crate) last_assistant: Option<MessageRef>,
    pub(crate) inferences: u32,
    pub(crate) tool_calls: u32,
    pub(crate) output_budget: usize,
    pub(crate) usage: ExecutionUsage,
}

/// Runs one owned execution from admission through bounded settlement, writer
/// release, and linearized terminal handoff.
pub(crate) async fn run_owned(
    service: &LoopService,
    initial: AdmittedInput,
    context: &RunContext,
    permit: Arc<OwnedSemaphorePermit>,
) -> Option<Dispatch> {
    let conversation = initial.conversation;
    let outcome = run_body(service, &initial, context, &permit).await;
    match outcome {
        Ok(Finished::Clean(mut state, mut termination)) => loop {
            if termination == RunTermination::Completed {
                let boundary = {
                    let mut coord = service
                        .inner
                        .coordinator
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    coord.check_steer_or_begin_finish(conversation, context.execution)
                };
                if matches!(boundary, SteerBoundary::Continue) {
                    let storage = Storage::new(
                        Arc::clone(&service.inner.services.conversations),
                        Arc::clone(&permit),
                    );
                    match continue_after_steers(service, &storage, &initial, &mut state, context)
                        .await
                    {
                        Ok(next_term) => {
                            termination = next_term;
                            continue;
                        }
                        Err(err) => {
                            release_writer(&storage, &mut state).await;
                            drop(storage);
                            return finalize_terminal(
                                service,
                                conversation,
                                context,
                                Err(err),
                                permit,
                            );
                        }
                    }
                }
            }
            let storage = Storage::new(
                Arc::clone(&service.inner.services.conversations),
                Arc::clone(&permit),
            );
            release_writer(&storage, &mut state).await;
            drop(storage);
            let settled = settlement::settle(context, &state, termination);
            return finalize_terminal(service, conversation, context, Ok(settled), permit);
        },
        Ok(Finished::Released(outcome)) => {
            finalize_terminal(service, conversation, context, Ok(*outcome), permit)
        }
        Err(error) => finalize_terminal(service, conversation, context, Err(error), permit),
    }
}

enum Finished {
    Clean(Box<RunState>, RunTermination),
    Released(Box<RunOutcome>),
}

async fn release_writer(storage: &Storage, state: &mut RunState) {
    if let Some(writer) = state.writer.take() {
        let _ = storage.release_after(writer, Ok(())).await;
    }
}

fn finalize_terminal(
    service: &LoopService,
    conversation: north_conversations::ConversationId,
    context: &RunContext,
    result: Result<RunOutcome, LoopError>,
    permit: Arc<OwnedSemaphorePermit>,
) -> Option<Dispatch> {
    let mut coord = service
        .inner
        .coordinator
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    coord.finalize_and_handoff(
        conversation,
        context.execution,
        result,
        permit,
        &service.inner.shutdown,
        &service.inner.limits,
    )
}

async fn run_body(
    service: &LoopService,
    initial: &AdmittedInput,
    context: &RunContext,
    permit: &Arc<OwnedSemaphorePermit>,
) -> Result<Finished, LoopError> {
    context.check()?;
    let (resolved, authority) = resolve::agent(
        service,
        initial.agent.as_ref(),
        initial.model_override.as_ref(),
        initial.reasoning_override,
        context,
    )
    .await?;
    let storage = Storage::new(
        Arc::clone(&service.inner.services.conversations),
        Arc::clone(permit),
    );
    let wait = wait(service, context)?;
    context.record.set_phase(ExecutionPhase::Loading);
    let Some(writer) = storage
        .acquire_writer(initial.conversation, wait.clone())
        .await?
    else {
        return Err(LoopError::ConversationNotFound);
    };
    let mut state = history::load(service, &storage, initial, writer, &wait).await?;
    context.record.set_phase(ExecutionPhase::Recovering);
    let mut seen = match recovery::repair(service, &storage, &mut state, &wait, context).await {
        Ok(seen) => seen,
        Err(error) => {
            release_writer(&storage, &mut state).await;
            return Err(error);
        }
    };
    context.record.set_phase(ExecutionPhase::Preparing);
    if let Err(error) = history::commit_admitted_input(
        service, &storage, initial, &mut state, &wait, context, false,
    )
    .await
    {
        release_writer(&storage, &mut state).await;
        return Err(error);
    }
    let init_req = crate::projection::inference_request(
        state.snapshot.conversation_id,
        &resolved,
        &state.messages,
        &state.evidence,
        &service.inner.limits,
    );
    let init_digest = crate::projection::stable_prefix_digest(&init_req);
    context_budget::emit(context, &resolved, &state, init_digest, "resolution");
    match turn::drive_loop(
        service, &storage, &resolved, &authority, &mut state, &mut seen, &wait, context,
    )
    .await
    {
        Ok(RunTermination::Completed) => {
            Ok(Finished::Clean(Box::new(state), RunTermination::Completed))
        }
        Ok(other) => {
            let outcome = settlement::settle(context, &state, other);
            release_writer(&storage, &mut state).await;
            Ok(Finished::Released(Box::new(outcome)))
        }
        Err(error) => {
            release_writer(&storage, &mut state).await;
            Err(error)
        }
    }
}

async fn continue_after_steers(
    service: &LoopService,
    storage: &Storage,
    initial: &AdmittedInput,
    state: &mut RunState,
    context: &RunContext,
) -> Result<RunTermination, LoopError> {
    let wait = wait(service, context)?;
    let (resolved, authority) = resolve::agent(
        service,
        initial.agent.as_ref(),
        initial.model_override.as_ref(),
        initial.reasoning_override,
        context,
    )
    .await?;
    let mut seen = recovery::collect_seen(&state.messages)?;
    context.record.set_phase(ExecutionPhase::Preparing);
    turn::commit_pending_steers(service, storage, state, &wait, context).await?;
    turn::drive_loop(
        service, storage, &resolved, &authority, state, &mut seen, &wait, context,
    )
    .await
}

fn wait(service: &LoopService, context: &RunContext) -> Result<Wait, LoopError> {
    let timeout = service.inner.limits.writer_wait.min(context.remaining());
    if timeout.is_zero() {
        return Err(context.stopped());
    }
    Ok(Wait::with_cancellation(
        timeout,
        context.cancellation.clone(),
    ))
}
