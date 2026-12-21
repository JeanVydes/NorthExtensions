//! Core turn loop: steering consumption, inference step, assistant commit, and
//! tool batch orchestration.

use super::RunState;
use super::history;
use super::inference;
use super::tools;
use crate::LoopError;
use crate::outcome::RunTermination;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use north_agents::ResolvedAgent;
use north_conversations::{MessageEvidence, Wait};
use north_tools::ToolSnapshot;
use std::collections::BTreeSet;

enum Decision {
    Terminal(RunTermination),
    Tools,
}

#[allow(
    clippy::too_many_arguments,
    reason = "main turn loop orchestrates inference, assistant commit, tool batch, and steering"
)]
pub(super) async fn drive_loop(
    service: &LoopService,
    storage: &Storage,
    resolved: &ResolvedAgent,
    authority: &ToolSnapshot,
    state: &mut RunState,
    seen: &mut BTreeSet<norte_core::CallId>,
    wait: &Wait,
    context: &RunContext,
) -> Result<RunTermination, LoopError> {
    let limits = &service.inner.limits;
    loop {
        context.check()?;
        commit_pending_steers(service, storage, state, wait, context).await?;
        if state.inferences >= limits.max_inferences.get() {
            return Ok(RunTermination::InferenceLimit);
        }
        let (result, attempt_idx) = inference::infer_step(
            service,
            || {
                crate::projection::inference_request(
                    resolved,
                    &state.messages,
                    &state.evidence,
                    limits,
                )
            },
            context,
            authority,
            &state.messages,
            &state.evidence,
            &mut state.usage,
        )
        .await?;
        let continuity = result.continuity;
        let accumulated = result.accumulated;
        state.inferences = state
            .inferences
            .checked_add(1)
            .ok_or(LoopError::RequestLimit)?;
        let assistant = inference::materialize(accumulated, resolved)?;
        let finish = assistant
            .origin
            .as_ref()
            .map(|origin| origin.finish_reason.clone())
            .ok_or(LoopError::InvalidModelResponse)?;
        let calls = tools::calls(&assistant, seen)?;
        let decision = classify(&finish, calls.is_empty())?;
        let evidence = MessageEvidence {
            continuity: continuity.as_ref().ok().and_then(Clone::clone),
            ..Default::default()
        };
        let reference = match history::commit_assistant(
            service, storage, state, assistant, evidence, wait, context,
        )
        .await
        {
            Ok(reference) => reference,
            Err(LoopError::HistoryLimit) => return Ok(RunTermination::HistoryLimit),
            Err(error) => return Err(error),
        };
        if let Some(attempt) = state.usage.attempts.get_mut(attempt_idx) {
            attempt.committed_message = Some(reference);
        }
        continuity.map_err(LoopError::ContinuityEvidence)?;
        state.last_assistant = Some(reference);
        match decision {
            Decision::Terminal(termination) => return Ok(termination),
            Decision::Tools => {
                match tools::execute(service, storage, resolved, state, calls, wait, context)
                    .await?
                {
                    tools::BatchOutcome::Continue => {}
                    tools::BatchOutcome::Stopped(termination) => return Ok(termination),
                }
            }
        }
    }
}

async fn commit_pending_steers(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    wait: &Wait,
    context: &RunContext,
) -> Result<(), LoopError> {
    let steers = {
        let mut coord = service
            .inner
            .coordinator
            .lock()
            .map_err(|_| LoopError::OutcomeUnknown)?;
        coord.take_steers(state.snapshot.conversation_id, context.execution)
    };
    for steer in &steers {
        history::commit_admitted_input(service, storage, steer, state, wait, context, true).await?;
    }
    Ok(())
}

fn classify(finish: &norte_core::FinishReason, calls_empty: bool) -> Result<Decision, LoopError> {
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
