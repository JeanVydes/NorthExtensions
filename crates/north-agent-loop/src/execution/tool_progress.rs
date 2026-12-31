//! Bounded tool progress sink and native tool-call batch extraction.

use crate::LoopError;
use crate::observe::{ObservationEvent, ToolStreamKind};
use crate::ring::ExecutionRecord;
use norte_core::{CallId, Message, ProgressSink, ToolCallPart, ToolProgress, ToolStream};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Maximum UTF-8 bytes retained per tool progress observation event.
const MAX_PROGRESS_BYTES: usize = 512;

/// Non-blocking progress sink forwarding bounded chunks to the execution ring.
pub(super) struct RingProgressSink {
    pub(super) access: Option<north_tools::ToolAccess>,
    pub(super) call_id: CallId,
    pub(super) record: Arc<ExecutionRecord>,
}

impl ProgressSink for RingProgressSink {
    fn send(&self, progress: ToolProgress) {
        let Some(access) = self.access.as_ref().filter(|a| a.permits_progress()) else {
            return;
        };
        let stream = match progress.stream {
            ToolStream::Stderr => ToolStreamKind::Stderr,
            _ => ToolStreamKind::Stdout,
        };
        let text = String::from_utf8_lossy(
            progress
                .bytes
                .get(..MAX_PROGRESS_BYTES)
                .unwrap_or(&progress.bytes),
        );
        let bounded = truncate_utf8(text.as_ref(), MAX_PROGRESS_BYTES);
        if !bounded.is_empty() {
            self.record.progress(
                access.clone(),
                ObservationEvent::ToolProgress {
                    call_id: self.call_id,
                    stream,
                    message: bounded,
                },
            );
        }
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > max_bytes {
            break;
        }
        end = next;
    }
    text.get(..end).unwrap_or_default().to_owned()
}

/// Validates the batch shape and returns it in model order.
pub(super) fn calls(
    assistant: &Message,
    seen: &mut BTreeSet<CallId>,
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
