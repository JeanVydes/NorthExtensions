//! Native tool batch validation and sequential execution.
//!
//! One assistant batch executes in order. Each authorized result is committed
//! before the next call starts, so a completed external effect is never left
//! without its committed result when the process can still commit it.

use super::RunState;
use super::history::commit_message;
use crate::LoopError;
use crate::disclosure;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{Message, ToolCallPart, ToolContext, ToolResultPart};
use north_agents::ResolvedAgent;
use north_conversations::Wait;
use std::collections::BTreeSet;

/// Fixed explanation for a call whose tool is not in the effective snapshot.
pub(super) const UNAVAILABLE: &str = "The requested tool is unavailable for this execution.";

/// Validates the batch shape and returns it in model order.
pub(super) fn calls(assistant: &Message) -> Result<Vec<ToolCallPart>, LoopError> {
    let mut seen = BTreeSet::new();
    let mut calls = Vec::new();
    for call in assistant.tool_calls() {
        if !seen.insert(call.call_id) {
            return Err(LoopError::DuplicateToolCall);
        }
        calls.push(call.clone());
    }
    Ok(calls)
}

/// Executes and commits one validated batch.
pub(super) async fn execute(
    service: &LoopService,
    storage: &Storage,
    resolved: &ResolvedAgent,
    state: &mut RunState,
    calls: Vec<ToolCallPart>,
    wait: &Wait,
    context: &RunContext,
) -> Result<(), LoopError> {
    let registry = resolved.tools().registry();
    // The tool observes the run's own cancellation and absolute deadline.
    let base = ToolContext::new().with_cancellation(context.cancellation.clone());
    for call in calls {
        context.check()?;
        let result = match resolved.tools().identity(&call.name) {
            None => ToolResultPart::error(call.call_id, UNAVAILABLE),
            Some(_identity) => {
                let scoped = base.clone().with_call(call.call_id);
                let executed = tokio::select! {
                    biased;
                    () = context.cancellation.cancelled() => return Err(context.stopped()),
                    result = registry.execute(&scoped, &call.name, call.arguments.clone()) => result,
                };
                match executed {
                    Ok(output) => disclosure::result(
                        &service.limits,
                        &mut state.output_budget,
                        call.call_id,
                        output,
                    )?,
                    Err(_) if context.cancellation.is_cancelled() => return Err(context.stopped()),
                    Err(error) => return Err(LoopError::ToolExecution(error)),
                }
            }
        };
        state.tool_calls = state
            .tool_calls
            .checked_add(1)
            .ok_or(LoopError::RequestLimit)?;
        commit_message(storage, state, Message::tool(vec![result]), wait).await?;
    }
    Ok(())
}
