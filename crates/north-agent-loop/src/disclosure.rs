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
        check_json_depth(structured, 0)?;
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

/// Iteratively verifies JSON nesting depth without risking stack overflow.
#[allow(
    clippy::disallowed_types,
    reason = "validates nesting depth of native SDK ToolOutput::structured JSON"
)]
fn check_json_depth(root: &serde_json::Value, start_depth: usize) -> Result<(), LoopError> {
    let mut stack = vec![(root, start_depth)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_JSON_DEPTH {
            return Err(LoopError::RequestLimit);
        }
        let next = depth.checked_add(1).ok_or(LoopError::RequestLimit)?;
        match value {
            serde_json::Value::Array(items) => {
                for item in items {
                    stack.push((item, next));
                }
            }
            serde_json::Value::Object(map) => {
                for item in map.values() {
                    stack.push((item, next));
                }
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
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
