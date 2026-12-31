//! Classify `norte_core::Error` returned by tool execution into model-recoverable
//! feedback vs. fatal opaque executor failures.

use super::RunState;
use super::settlement;
use crate::LoopError;
use crate::disclosure;
use crate::persistence::Storage;
use crate::service::{LoopService, RunContext};
use norte_core::{CallId, Error, ToolCallPart, ToolOutput, ToolResultPart};
use std::sync::Arc;

const MAX_FEEDBACK_BYTES: usize = 2048;
const ENVELOPE_MARGIN_BYTES: usize = 128;
const MIN_FEEDBACK_BYTES: usize = 64;

/// Outcome of classifying one `norte_core::Error` from `registry.execute()`.
pub(super) enum ToolErrorClass {
    /// Pre-execution argument or lookup failure: the tool never started.
    PreExecution(String),
    /// Authorized tool execution failure that the model can act on.
    Recoverable(String),
    /// Opaque or internal executor failure: never disclose diagnostic text.
    Fatal,
}

/// Classifies a tool error while keeping feedback bounded to disclosure limits.
pub(super) fn classify(error: &Error, max_bytes: usize) -> ToolErrorClass {
    match error {
        Error::InvalidToolArguments { tool, reason } => ToolErrorClass::PreExecution(bound(
            format!("Invalid arguments for tool `{tool}`: {reason}"),
            max_bytes,
        )),
        Error::ToolNotFound(_) => {
            ToolErrorClass::PreExecution(super::tools::UNAVAILABLE.to_owned())
        }
        Error::InvalidInput(reason) => {
            ToolErrorClass::Recoverable(bound(format!("Invalid tool input: {reason}"), max_bytes))
        }
        Error::ToolFailed { tool, reason, code } => {
            let text = match code {
                Some(code) => format!("Tool `{tool}` failed ({code}): {reason}"),
                None => format!("Tool `{tool}` failed: {reason}"),
            };
            ToolErrorClass::Recoverable(bound(text, max_bytes))
        }
        Error::ToolTimeout { tool, timeout } => ToolErrorClass::Recoverable(bound(
            format!("Tool `{tool}` timed out after {}ms.", timeout.as_millis()),
            max_bytes,
        )),
        Error::LimitExceeded { what, limit } => ToolErrorClass::Recoverable(bound(
            format!("Tool limit exceeded: {what} exceeds limit of {limit}."),
            max_bytes,
        )),
        Error::Io(io_err) => ToolErrorClass::Recoverable(bound(
            format!("Tool I/O error ({:?}): {io_err}", io_err.kind()),
            max_bytes,
        )),
        _ => ToolErrorClass::Fatal,
    }
}

/// Converts recoverable feedback into a bounded `ToolResultPart`, or settles
/// and returns `Err` for fatal opaque or disclosure-bound failures.
pub(super) async fn settle_error(
    service: &LoopService,
    storage: &Storage,
    state: &mut RunState,
    call_id: CallId,
    after_this: &[ToolCallPart],
    context: &RunContext,
    error: Error,
) -> Result<(ToolResultPart, bool), LoopError> {
    let limits = &service.inner.limits;
    let (message, started) = match classify(&error, limits.max_tool_output_bytes.get()) {
        ToolErrorClass::PreExecution(msg) => (msg, false),
        ToolErrorClass::Recoverable(msg) => (msg, true),
        ToolErrorClass::Fatal => {
            settlement::failed_call(service, storage, state, call_id, after_this, context).await?;
            return Err(LoopError::ToolExecution(Arc::new(error)));
        }
    };
    match disclosure::result(
        limits,
        &mut state.output_budget,
        call_id,
        ToolOutput::error(message),
    ) {
        Ok(part) => Ok((part, started)),
        Err(err) => {
            settlement::failed_call(service, storage, state, call_id, after_this, context).await?;
            Err(err)
        }
    }
}

fn bound(mut text: String, max_bytes: usize) -> String {
    let cap = if max_bytes >= ENVELOPE_MARGIN_BYTES {
        max_bytes
            .saturating_sub(ENVELOPE_MARGIN_BYTES)
            .clamp(MIN_FEEDBACK_BYTES, MAX_FEEDBACK_BYTES)
    } else {
        max_bytes
    };
    if text.len() <= cap {
        return text;
    }
    let suffix = "...";
    let target = cap.saturating_sub(suffix.len());
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > target {
            break;
        }
        end = next;
    }
    text.truncate(end);
    if target > 0 {
        text.push_str(suffix);
    }
    text
}
