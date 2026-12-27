//! Preserve authorized native tool results within explicit disclosure bounds.
//!
//! Executor diagnostics never become model content: only the native output the
//! provider already authorized is carried, and only when its shape, nesting
//! depth, and serialized JSON byte size are within configured bounds.

use crate::LoopError;
use crate::limits::LoopLimits;
use norte_core::{CallId, Part, ToolOutput, ToolResultPart};
use std::io::{Error, Write};

/// Maximum nesting depth permitted in disclosed JSON values (`D3-R07`).
pub(crate) const MAX_JSON_DEPTH: usize = 64;

/// Converts one authorized native output into a bounded result part.
pub(crate) fn result(
    limits: &LoopLimits,
    remaining: &mut usize,
    call_id: CallId,
    native: ToolOutput,
) -> Result<ToolResultPart, LoopError> {
    let failed = native.is_error;
    if native.parts.len() > limits.max_tool_output_parts.get() {
        return Err(LoopError::RequestLimit);
    }
    for part in &native.parts {
        match part {
            Part::Text(_) => {}
            Part::Media(media) if media.inline_len() <= limits.max_part_bytes.get() => {}
            Part::Media(_) => return Err(LoopError::RequestLimit),
            _ => return Err(LoopError::DisclosureDenied),
        }
    }
    if let Some(structured) = &native.structured {
        check_json_depth(structured)?;
    }
    let result = ToolResultPart {
        call_id,
        parts: native.parts,
        structured: native.structured,
        is_error: failed,
    };
    let size = encoded_size(&result, limits.max_tool_output_bytes.get())?;
    *remaining = remaining.checked_sub(size).ok_or(LoopError::RequestLimit)?;
    Ok(result)
}

#[allow(
    clippy::disallowed_types,
    reason = "iterator frame validates nesting depth of native SDK ToolOutput::structured JSON"
)]
enum JsonFrame<'a> {
    Array(std::slice::Iter<'a, serde_json::Value>),
    Object(serde_json::map::Values<'a>),
}

/// Iteratively verifies JSON nesting depth using `O(MAX_JSON_DEPTH)` memory
/// regardless of object or array width (`D3-R07`, `H38-02`).
#[allow(
    clippy::disallowed_types,
    reason = "validates nesting depth of native SDK ToolOutput::structured JSON"
)]
fn check_json_depth(root: &serde_json::Value) -> Result<(), LoopError> {
    let mut stack: Vec<JsonFrame<'_>> = Vec::new();
    push_frame(root, &mut stack)?;
    while let Some(frame) = stack.last_mut() {
        let next = match frame {
            JsonFrame::Array(iter) => iter.next(),
            JsonFrame::Object(iter) => iter.next(),
        };
        match next {
            Some(child) => push_frame(child, &mut stack)?,
            None => {
                let _ = stack.pop();
            }
        }
    }
    Ok(())
}

#[allow(
    clippy::disallowed_types,
    reason = "validates nesting depth of native SDK ToolOutput::structured JSON"
)]
fn push_frame<'a>(
    value: &'a serde_json::Value,
    stack: &mut Vec<JsonFrame<'a>>,
) -> Result<(), LoopError> {
    match value {
        serde_json::Value::Array(items) => {
            if stack.len() >= MAX_JSON_DEPTH {
                return Err(LoopError::RequestLimit);
            }
            stack.push(JsonFrame::Array(items.iter()));
        }
        serde_json::Value::Object(map) => {
            if stack.len() >= MAX_JSON_DEPTH {
                return Err(LoopError::RequestLimit);
            }
            stack.push(JsonFrame::Object(map.values()));
        }
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {}
    }
    Ok(())
}

/// Encoded size of the native result, bounded while writing.
fn encoded_size(result: &ToolResultPart, limit: usize) -> Result<usize, LoopError> {
    let mut counter = Counting { left: limit };
    serde_json::to_writer(&mut counter, result).map_err(|_| LoopError::RequestLimit)?;
    Ok(limit.saturating_sub(counter.left))
}

struct Counting {
    left: usize,
}

impl Write for Counting {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.left = self
            .left
            .checked_sub(bytes.len())
            .ok_or_else(|| Error::other("tool result too large"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
