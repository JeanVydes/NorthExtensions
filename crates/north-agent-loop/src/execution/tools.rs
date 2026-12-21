//! Native tool batch validation and sequential execution.
//!
//! One assistant batch executes in order. Each authorized result is committed
//! before the next call starts, so a completed external effect is never left
//! without its committed result when the process can still commit it.

use super::RunState;
use super::history::{commit_message_with, loop_provenance};
use super::tool_authority;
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
pub(super) fn calls(
    assistant: &Message,
    seen: &mut BTreeSet<norte_core::CallId>,
) -> Result<Vec<ToolCallPart>, LoopError> {
    if assistant
        .parts
        .iter()
        .any(|part| matches!(part, norte_core::Part::ToolResult(_)))
    {
        return Err(LoopError::InvalidModelResponse);
    }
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
        let mut provenance = None;
        let call_id = call.call_id;
        let result = match resolved.tools().identity(&call.name) {
            None => ToolResultPart::error(call.call_id, UNAVAILABLE),
            Some(_) if !resolved.tools().is_authorized(&call.name) => {
                ToolResultPart::error(call.call_id, UNAVAILABLE)
            }
            Some(identity) => {
                provenance = Some(identity.clone());
                let tool_name = call.name;
                let scoped = base.clone().with_call(call_id);
                let mut executed =
                    std::pin::pin!(registry.execute(&scoped, &tool_name, call.arguments));
                // On stop, keep awaiting the same future instead of abandoning
                // it: capacity and authority stay held until the executor
                // settles. A cooperative executor observes the tool context
                // cancellation; an uncooperative one bounds shutdown.
                let mut stopped = false;
                let settled = loop {
                    tokio::select! {
                        biased;
                        () = context.cancellation.cancelled(), if !stopped => stopped = true,
                        result = executed.as_mut() => break result,
                    }
                };
                if stopped {
                    // A cancelled run has no authority to disclose a late result.
                    // The next run repairs the pending call without reexecution.
                    drop(settled);
                    return Err(context.stopped());
                }
                context.check()?;
                if !resolved.tools().is_authorized(&tool_name) {
                    return Err(LoopError::DisclosureDenied);
                }
                match settled {
                    Ok(output) => disclosure::result(
                        &service.inner.limits,
                        &mut state.output_budget,
                        call_id,
                        output,
                    )?,
                    Err(error) => return Err(LoopError::ToolExecution(error)),
                }
            }
        };
        state.tool_calls = state
            .tool_calls
            .checked_add(1)
            .ok_or(LoopError::RequestLimit)?;
        let message_provenance = match &provenance {
            Some(tool_id) => {
                north_conversations::MessageProvenance::Extension(tool_id.extension.clone())
            }
            None => loop_provenance()?,
        };
        let evidence = tool_authority::evidence(call_id, provenance)?;
        commit_message_with(
            storage,
            state,
            Message::tool(vec![result]),
            message_provenance,
            evidence,
            wait,
        )
        .await?;
    }
    Ok(())
}
