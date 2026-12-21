//! One conversational execution.
//!
//! The committed conversation is authoritative. The run keeps one logical
//! writer, commits the assistant message before any tool effect, and never
//! retries an external effect after an interruption.

mod history;
mod inference;
mod recovery;
mod resolve;
mod settlement;
mod tool_authority;
mod tools;

use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use crate::{LoopError, RunRequest};
use norte_core::Message;
use north_conversations::{ContentRevision, ConversationSnapshot, ConversationWriter, Wait};
use std::sync::Arc;

pub(crate) use inference::materialize;

/// Execution-local projection of the committed conversation.
pub(crate) struct RunState {
    pub(crate) writer: Option<ConversationWriter>,
    pub(crate) snapshot: ConversationSnapshot,
    pub(crate) revision: ContentRevision,
    pub(crate) messages: Vec<Message>,
    pub(crate) evidence: Vec<north_conversations::MessageEvidence>,
    pub(crate) last_assistant: Option<north_conversations::MessageRef>,
    pub(crate) inferences: u32,
    pub(crate) tool_calls: u32,
    pub(crate) output_budget: usize,
}

/// Runs the complete algorithm for one admitted request.
pub(crate) async fn run(
    service: &LoopService,
    request: &RunRequest,
    context: &RunContext,
    capacity: &Arc<tokio::sync::OwnedSemaphorePermit>,
) -> Result<crate::RunOutcome, LoopError> {
    context.check()?;
    let resolution = resolve::agent(service, request, context).await?;
    let storage = Storage::new(
        std::sync::Arc::clone(&service.inner.services.conversations),
        std::sync::Arc::clone(capacity),
    );
    let wait = wait(service, context)?;
    let Some(writer) = storage
        .acquire_writer(request.conversation, wait.clone())
        .await?
    else {
        return Err(LoopError::ConversationNotFound);
    };
    let mut state = match history::load(service, &storage, request, writer, &wait, context).await {
        Ok(state) => state,
        Err(error) => return Err(error),
    };
    let outcome = execute(
        service,
        &storage,
        &resolution,
        request,
        &mut state,
        &wait,
        context,
    )
    .await;
    let writer = state.writer.take();
    match (outcome, writer) {
        (Ok(outcome), Some(writer)) => {
            storage.release_writer(writer).await?;
            Ok(outcome)
        }
        (Err(error), Some(writer)) => {
            let _ = storage.release_writer(writer).await;
            Err(error)
        }
        (Ok(outcome), None) => Ok(outcome),
        (Err(error), None) => Err(error),
    }
}

async fn execute(
    service: &LoopService,
    storage: &Storage,
    resolution: &(north_agents::ResolvedAgent, north_tools::ToolSnapshot),
    request: &RunRequest,
    state: &mut RunState,
    wait: &Wait,
    context: &RunContext,
) -> Result<crate::RunOutcome, LoopError> {
    let (resolved, authority) = resolution;
    let mut seen = recovery::repair(storage, state, wait).await?;
    history::commit_user(storage, request, state, wait).await?;
    let limits = &service.inner.limits;
    loop {
        context.check()?;
        if state.inferences >= limits.max_inferences.get() {
            return Ok(settlement::settle(
                state,
                crate::RunTermination::InferenceLimit,
            ));
        }
        let inference = projection_request(resolved, state, service);
        let result = inference::infer(
            service,
            inference,
            context,
            authority,
            &state.messages,
            &state.evidence,
        )
        .await?;
        let continuity = result.continuity;
        let accumulated = result.accumulated;
        state.inferences = state
            .inferences
            .checked_add(1)
            .ok_or(LoopError::RequestLimit)?;
        let assistant = materialize(accumulated, resolved)?;
        let finish = assistant
            .origin
            .as_ref()
            .map(|origin| origin.finish_reason.clone())
            .ok_or(LoopError::InvalidModelResponse)?;
        // Reject malformed batches before they can make future recovery fail.
        let calls = tools::calls(&assistant, &mut seen)?;
        let decision = classify(&finish, calls.is_empty())?;
        let evidence = north_conversations::MessageEvidence {
            continuity: continuity.as_ref().ok().and_then(Clone::clone),
            ..Default::default()
        };
        let reference =
            history::commit_assistant(storage, state, assistant, evidence, wait).await?;
        continuity.map_err(LoopError::ContinuityEvidence)?;
        state.last_assistant = Some(reference);
        match decision {
            Decision::Terminal(termination) => return Ok(settlement::settle(state, termination)),
            Decision::Tools => {
                let batch = u32::try_from(calls.len()).unwrap_or(u32::MAX);
                if state.tool_calls.saturating_add(batch) > limits.max_tool_calls.get() {
                    return Ok(settlement::settle(
                        state,
                        crate::RunTermination::ToolCallLimit,
                    ));
                }
                tools::execute(service, storage, resolved, state, calls, wait, context).await?;
            }
        }
    }
}

fn projection_request(
    resolved: &north_agents::ResolvedAgent,
    state: &RunState,
    service: &LoopService,
) -> north_inference_api::InferenceRequest {
    crate::projection::inference_request(
        resolved,
        &state.messages,
        &state.evidence,
        &service.inner.limits,
    )
}

/// What the settled assistant response requires next.
enum Decision {
    Terminal(crate::RunTermination),
    Tools,
}

fn classify(finish: &norte_core::FinishReason, calls_empty: bool) -> Result<Decision, LoopError> {
    use crate::RunTermination;
    use norte_core::FinishReason;
    let terminal = match finish {
        FinishReason::Stop => Decision::Terminal(RunTermination::Completed),
        FinishReason::Length => Decision::Terminal(RunTermination::OutputLimit),
        FinishReason::Refusal => Decision::Terminal(RunTermination::Refused),
        FinishReason::ContentFilter => Decision::Terminal(RunTermination::ContentFiltered),
        FinishReason::Cancelled => Decision::Terminal(RunTermination::Cancelled),
        FinishReason::ToolCalls => {
            if calls_empty {
                return Err(LoopError::InvalidModelResponse);
            }
            Decision::Tools
        }
        FinishReason::Other(_) => Decision::Terminal(RunTermination::Interrupted),
        _ => return Err(LoopError::InvalidModelResponse),
    };
    if !calls_empty && !matches!(terminal, Decision::Tools) {
        return Err(LoopError::InvalidModelResponse);
    }
    Ok(terminal)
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
