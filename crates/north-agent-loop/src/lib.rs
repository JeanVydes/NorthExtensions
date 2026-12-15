//! A bounded consumer of North's supervised inference capability.
//!
//! One task may finish immediately or make one tool call and continue once.
//! The host selects the model and grants access; this crate owns only the
//! request sequence. North owns admission, deadlines and child settlement.

mod calculator;

pub use calculator::Calculator;
use norte_core::{
    Accumulated, ContinuityAdapter, FinishReason, Message, ModelRef, ModelRequest, Part,
    ReplayDecision, Role, StreamLimits,
};
use north_runtime::{
    ExecutionId, Store,
    supervisor::{Inference, SupervisionError},
};
use thiserror::Error;

const MAX_TASK_BYTES: usize = 4096;
const MAX_ANSWER_BYTES: usize = 8192;

/// A process-local result, delivered by the host after parent settlement.
/// This does not retain the task, tool inputs or hidden model reasoning.
pub struct Answer {
    /// Nonempty final text, at most 8192 UTF-8 bytes.
    pub text: String,
    /// The one or two settled inference identities, in request order.
    pub children: Vec<ExecutionId>,
    /// Number of completed calculations (zero or one).
    pub tool_calls: u8,
}

/// Failures stop the loop. No error authorizes automatic resubmission.
#[derive(Debug, Error)]
pub enum LoopError<E> {
    /// Empty or oversized task.
    #[error("task must contain text and fit in 4096 bytes")]
    Task,
    /// The SDK rejected the tool declaration.
    #[error("invalid tool declaration")]
    Declaration,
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
    /// A tool argument was missing, invalid or unexpected.
    #[error("invalid tool arguments")]
    Arguments,
    /// The host refused the calculation at use time.
    #[error("tool access denied")]
    Denied,
    /// The provider adapter refused to replay this history.
    #[error("model continuity rejected")]
    Continuity,
}

/// Run a task in an admitted behavior. Supply the adapter for the exact
/// supervised model, not a second model handle. Only the first request
/// advertises a tool. Neither tool execution nor inference detaches work.
///
/// # Errors
/// Rejects invalid input, incomplete responses, denied or malformed tool
/// calls, unsafe replay, capacity limits and supervised inference failures.
pub async fn run<S, G>(
    task: &str,
    model: &ModelRef,
    continuity: &dyn ContinuityAdapter,
    inference: &mut Inference<S>,
    calculator: &Calculator<G>,
) -> Result<Answer, LoopError<S::Error>>
where
    S: Store + Send + Sync + 'static,
    G: Fn() -> bool + Sync,
{
    if task.len() > MAX_TASK_BYTES || task.trim().is_empty() {
        return Err(LoopError::Task);
    }
    let spec = calculator::spec()?;
    let mut history = vec![Message::user(task)];
    let mut first = request(model, history.clone());
    first.tools.push(spec.clone());
    let (id, response) = inference
        .infer(first)
        .await
        .map_err(|error| LoopError::Inference(Box::new(error)))?;
    let mut children = vec![id];
    let (assistant, reason) = interpret(response)?;
    let calls = assistant.tool_calls();
    let [call] = calls.as_slice() else {
        if !calls.is_empty() {
            return Err(LoopError::Limit);
        }
        return finish(&assistant, &reason, children, 0);
    };
    let result = calculator.calculate(&spec, call)?;
    history.push(assistant);
    history.push(Message::tool(vec![result]));
    let next = replay(model, continuity, &history)?;
    let (id, response) = inference
        .infer(request(model, next))
        .await
        .map_err(|error| LoopError::Inference(Box::new(error)))?;
    children.push(id);
    let (assistant, reason) = interpret(response)?;
    finish(&assistant, &reason, children, 1)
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
    for message in &mut projected {
        for part in &mut message.parts {
            let Some(token) = part.continuity() else {
                continue;
            };
            match adapter.replay(target, history, token) {
                ReplayDecision::Replay => {}
                ReplayDecision::Drop => *part = part.clone().without_continuity(),
                ReplayDecision::Downgrade(replacement) => *part = *replacement,
                _ => return Err(LoopError::Continuity),
            }
        }
    }
    Ok(projected)
}
