//! A bounded consumer of North's supervised inference capability.
//!
//! The host supplies the SDK tool registry and an explicit budget.
//! The host selects the model and grants access; this crate owns only the
//! request sequence. North owns admission, deadlines and child settlement.

mod disclosure;

use norte_core::{
    Accumulated, ContinuityAdapter, FinishReason, Message, ModelRef, ModelRequest, Part,
    ReplayDecision, Role, StreamLimits, ToolContext, ToolName, ToolOutput, ToolRegistry,
};
use north_runtime::{
    ExecutionId, Store,
    supervisor::{Inference, SupervisionError},
};
use thiserror::Error;

const MAX_TASK_BYTES: usize = 4096;
const MAX_ANSWER_BYTES: usize = 8192;

/// Operator-supplied system text. Sent to the provider; never include secrets.
#[derive(Clone)]
pub struct Instructions(String);

impl Instructions {
    /// Accept nonblank text of at most 4096 UTF-8 bytes.
    #[must_use]
    pub fn new(text: String) -> Option<Self> {
        (text.len() <= 4096 && !text.trim().is_empty()).then_some(Self(text))
    }

    /// Exact text for binding the host's admission fingerprint.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
/// A process-local result, delivered by the host after parent settlement.
pub struct Answer {
    /// Nonempty final text, at most 8192 UTF-8 bytes.
    pub text: String,
    /// The settled inference identities, in request order.
    pub children: Vec<ExecutionId>,
    /// Number of completed tool calls.
    pub tool_calls: u8,
}
/// Failures stop the loop. No error authorizes automatic resubmission.
#[derive(Debug, Error)]
pub enum LoopError<E> {
    /// Empty or oversized task.
    #[error("task must contain text and fit in 4096 bytes")]
    Task,
    /// North did not deliver a settled inference.
    #[error("supervised inference failed")]
    Inference(#[source] Box<SupervisionError<E>>),
    /// No successful, final answer was available.
    #[error("incomplete or inconsistent model response")]
    Incomplete,
    /// The response exceeded a call, step or output bound.
    #[error("agent loop budget exhausted")]
    Limit,
    /// A model requested an undeclared tool.
    #[error("unknown tool")]
    UnknownTool,
    /// A bound tool refused or failed the invocation. Never echo raw tool errors.
    #[error("tool execution failed")]
    Tool,
    /// The supplied execution context was cancelled.
    #[error("tool context cancelled")]
    Cancelled,
    /// The provider adapter refused to replay this history.
    #[error("model continuity rejected")]
    Continuity,
}
/// Per-task ceilings; every tool round must leave room for another inference.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    inferences: u8,
    calls: u8,
}
impl Budget {
    /// Accept 1–16 inferences and 0–32 tool calls.
    #[must_use]
    pub fn new(inferences: u8, calls: u8) -> Option<Self> {
        ((1..=16).contains(&inferences) && calls <= 32).then_some(Self { inferences, calls })
    }

    /// The same ceiling can bound the host's child admission keys.
    #[must_use]
    pub fn inferences(self) -> u8 {
        self.inferences
    }
    /// Maximum native tool calls per task.
    #[must_use]
    pub fn calls(self) -> u8 {
        self.calls
    }
}
/// Run an admitted behavior with the host's SDK tools. Each executor must
/// check its own authority; an advertised declaration is not a grant.
/// Pair the SDK registry with an explicit disclosure decision. Return `None`
/// to deny, or an approved native output, excluding private data and audit
/// metadata. Functional failures can be returned as approved error outputs;
/// executor failures and cancellation never become model messages. Each
/// approved result is limited to 32 parts and 16 KiB including its envelope,
/// with 128 KiB across results. Native preservation does not guarantee that
/// every provider wire supports media, citations or structured content.
///
/// # Errors
/// Rejects malformed or repeated calls, failed tools, invalid continuity,
/// exhausted budgets and supervised inference failures.
pub async fn run<S: Store + Send + Sync + 'static>(
    (task, instructions): (&str, Option<&Instructions>),
    model: &ModelRef,
    continuity: &dyn ContinuityAdapter,
    inference: &mut Inference<S>,
    (tools, disclose): (
        &ToolRegistry,
        impl Fn(&ToolName, ToolOutput) -> Option<ToolOutput> + Send + Sync,
    ),
    context: &ToolContext,
    budget: Budget,
) -> Result<Answer, LoopError<S::Error>> {
    if task.len() > MAX_TASK_BYTES || task.trim().is_empty() {
        return Err(LoopError::Task);
    }
    if tools.len() > 32 {
        return Err(LoopError::Limit);
    }
    let mut history = Vec::new();
    if let Some(system) = instructions {
        history.push(Message::system(system.as_str()));
    }
    history.push(Message::user(task));
    let mut children = Vec::new();
    let mut seen = Vec::new();
    let mut remaining = disclosure::TOTAL;
    for step in 1..=budget.inferences {
        if context.is_cancelled() {
            return Err(LoopError::Cancelled);
        }
        let mut next = request(model, replay(model, continuity, &history)?);
        let available = usize::from(budget.calls).saturating_sub(seen.len());
        let allowed = step < budget.inferences && available > 0;
        if allowed {
            next.tools = tools.specs();
        }
        let (id, response) = inference
            .infer(next)
            .await
            .map_err(|error| LoopError::Inference(Box::new(error)))?;
        children.push(id);
        let (assistant, reason) = interpret(response)?;
        let calls = assistant.tool_calls();
        if calls.is_empty() {
            return finish(
                &assistant,
                &reason,
                children,
                u8::try_from(seen.len()).map_err(|_| LoopError::Limit)?,
            );
        }
        if reason != FinishReason::ToolCalls {
            return Err(LoopError::Incomplete);
        }
        if !allowed || calls.len() > available {
            return Err(LoopError::Limit);
        }
        for call in &calls {
            if tools.get(&call.name).is_none() {
                return Err(LoopError::UnknownTool);
            }
            if seen.contains(&call.call_id) {
                return Err(LoopError::Incomplete);
            }
            seen.push(call.call_id);
        }
        let mut results = Vec::new();
        for call in calls {
            if context.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            let scoped = context.clone().with_call(call.call_id);
            let output = tools
                .execute(&scoped, &call.name, call.arguments.clone())
                .await
                .map_err(|_| LoopError::Tool)?;
            if context.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            results.push(disclosure::result(
                &mut remaining,
                call.call_id,
                output,
                |native| disclose(&call.name, native),
            )?);
        }
        history.push(assistant);
        history.push(Message::tool(results));
    }
    Err(LoopError::Limit)
}

fn request(model: &ModelRef, messages: Vec<Message>) -> ModelRequest {
    let mut request = ModelRequest::new(model.clone(), messages);
    request.params.max_output_tokens = Some(2048);
    request.limits = StreamLimits {
        max_part_bytes: 32 * 1024,
        max_total_bytes: 64 * 1024,
        max_parts: 32,
        max_continuity_bytes: 32 * 1024,
    };
    request
}

fn interpret<E>(response: Accumulated) -> Result<(Message, FinishReason), LoopError<E>> {
    let Some(reason @ (FinishReason::Stop | FinishReason::ToolCalls)) = response.finish_reason
    else {
        return Err(LoopError::Incomplete);
    };
    if response.parts.iter().any(|part| {
        !matches!(
            part,
            Part::Text(_) | Part::Reasoning(_) | Part::ToolCall(_) | Part::Extension(_)
        )
    }) {
        return Err(LoopError::Incomplete);
    }
    Ok((Message::new(Role::Assistant, response.parts), reason))
}

fn finish<E>(
    assistant: &Message,
    reason: &FinishReason,
    children: Vec<ExecutionId>,
    tool_calls: u8,
) -> Result<Answer, LoopError<E>> {
    if assistant.has_tool_calls() {
        return Err(LoopError::Limit);
    }
    let text = assistant.text();
    if *reason != FinishReason::Stop || text.trim().is_empty() {
        return Err(LoopError::Incomplete);
    }
    if text.len() > MAX_ANSWER_BYTES {
        return Err(LoopError::Limit);
    }
    Ok(Answer {
        text,
        children,
        tool_calls,
    })
}

fn replay<E>(
    target: &ModelRef,
    adapter: &dyn ContinuityAdapter,
    history: &[Message],
) -> Result<Vec<Message>, LoopError<E>> {
    // Every decision sees the same native history, never a partially
    // downgraded prefix. Preserve the SDK's tool identifiers and opaque parts.
    let mut projected = history.to_vec();
    let mut remaining = disclosure::TOTAL;
    for message in &mut projected {
        for part in &mut message.parts {
            if let Part::ToolResult(result) = part {
                for child in &mut result.parts {
                    project(target, adapter, history, child)?;
                    if !matches!(child, Part::Text(_) | Part::Media(_)) {
                        return Err(LoopError::Continuity);
                    }
                }
                disclosure::check_size(&mut remaining, result)?;
            } else {
                project(target, adapter, history, part)?;
            }
        }
    }
    Ok(projected)
}

fn project<E>(
    target: &ModelRef,
    adapter: &dyn ContinuityAdapter,
    history: &[Message],
    part: &mut Part,
) -> Result<(), LoopError<E>> {
    let Some(token) = part.continuity() else {
        return Ok(());
    };
    match adapter.replay(target, history, token) {
        ReplayDecision::Replay => {}
        ReplayDecision::Drop => *part = part.clone().without_continuity(),
        ReplayDecision::Downgrade(replacement) => *part = *replacement,
        _ => return Err(LoopError::Continuity),
    }
    Ok(())
}
