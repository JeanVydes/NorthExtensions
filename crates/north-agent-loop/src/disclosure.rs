//! Preserve authorized native results. Never turn an executor failure into
//! a model-visible diagnostic, or let an executor choose the call identity.

use crate::LoopError;
use norte_core::{CallId, Part, ToolOutput, ToolResultPart};
use std::io::{Error, Write};

pub(super) const TOTAL: usize = 128 * 1024;

pub(super) fn result<E>(
    remaining: &mut usize,
    call_id: CallId,
    native: ToolOutput,
    disclose: impl FnOnce(ToolOutput) -> Option<ToolOutput>,
) -> Result<ToolResultPart, LoopError<E>> {
    let failed = native.is_error;
    let approved = disclose(native).ok_or(LoopError::Tool)?;
    if failed != approved.is_error || (approved.parts.is_empty() && approved.structured.is_none()) {
        return Err(LoopError::Tool);
    }
    if approved.parts.len() > 32 {
        return Err(LoopError::Limit);
    }
    if !approved
        .parts
        .iter()
        .all(|part| matches!(part, Part::Text(_) | Part::Media(_)))
    {
        return Err(LoopError::Tool);
    }
    let result = ToolResultPart {
        call_id,
        parts: approved.parts,
        structured: approved.structured,
        is_error: failed,
    };
    check_size(remaining, &result)?;
    Ok(result)
}

pub(super) fn check_size<E>(
    remaining: &mut usize,
    result: &ToolResultPart,
) -> Result<(), LoopError<E>> {
    if result
        .parts
        .iter()
        .any(|part| matches!(part, Part::Media(media) if media.inline_len() > 16_384))
    {
        return Err(LoopError::Limit);
    }
    let mut writer = Remaining(16_384);
    serde_json::to_writer(&mut writer, result).map_err(|_| LoopError::Limit)?;
    *remaining = remaining
        .checked_sub(16_384_usize.saturating_sub(writer.0))
        .ok_or(LoopError::Limit)?;
    Ok(())
}

// Bound encoded content, including citations, media, opaque continuity and
// structured payloads. Do not allocate a second copy of the serialized result.
struct Remaining(usize);

impl Write for Remaining {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| Error::other("result too large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_native_payload_and_correlates_functional_failure() {
        let id = CallId::new();
        let mut remaining = TOTAL;
        let mut output = ToolOutput::error("invalid selection");
        output.parts.push(Part::text("choose fewer lines"));
        output.structured = Some(true.into());
        let value = result::<()>(&mut remaining, id, output.clone(), Some).expect("authorized");
        assert_eq!(value.parts, output.parts);
        assert_eq!(value.structured, output.structured);
        assert_eq!(value.call_id, id);
        assert!(value.is_error);
        assert!(result::<()>(&mut remaining, id, output.clone(), |_| None).is_err());
        assert!(
            result::<()>(&mut remaining, id, output, |_| Some(ToolOutput::text("ok"))).is_err()
        );
    }

    #[test]
    fn caps_structured_results_and_part_count() {
        let id = CallId::new();
        let mut remaining = TOTAL;
        let control = ToolOutput {
            parts: vec![Part::ToolResult(ToolResultPart::text(id, "x"))],
            ..ToolOutput::default()
        };
        assert!(matches!(
            result::<()>(&mut remaining, id, control, Some),
            Err(LoopError::Tool)
        ));
        let output = ToolOutput::json("a".repeat(16_384).into());
        assert!(matches!(
            result::<()>(&mut remaining, id, output, Some),
            Err(LoopError::Limit)
        ));
        let many = ToolOutput {
            parts: vec![Part::text("x"); 33],
            ..ToolOutput::default()
        };
        assert!(matches!(
            result::<()>(&mut remaining, id, many, Some),
            Err(LoopError::Limit)
        ));
    }
}
