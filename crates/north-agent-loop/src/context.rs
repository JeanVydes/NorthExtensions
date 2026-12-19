//! Bounded, request-only projection of already disclosed tool text.

use norte_core::{Message, Part, Role};
use std::num::{NonZeroU64, NonZeroUsize};

/// Per-task ceilings; every tool round must leave room for another inference.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub(super) inferences: u8,
    pub(super) calls: u8,
    output_tokens: Option<NonZeroU64>,
    pub(super) visible_tool_text: Option<NonZeroUsize>,
}

impl Budget {
    /// Accept 1–16 inferences and 0–32 tool calls. The third argument is the
    /// native output-token cap requested on each inference; `None` deliberately
    /// omits the parameter. Omission is not a token or spend bound.
    #[must_use]
    pub fn new(inferences: u8, calls: u8, output_tokens: Option<NonZeroU64>) -> Option<Self> {
        ((1..=16).contains(&inferences) && calls <= 32).then_some(Self {
            inferences,
            calls,
            output_tokens,
            visible_tool_text: None,
        })
    }

    /// Limit visible tool-result text in each request, measured in UTF-8 bytes.
    /// This is neither a token budget nor a limit on other request content.
    /// Only unchanged, successful results made entirely of unsigned, uncited
    /// plain text without structured data qualify. The latest group is never reduced.
    /// A host enabling this policy must bind it to any durable parent identity
    /// used to deduplicate behavior admissions.
    #[must_use]
    pub fn with_visible_tool_text_limit(mut self, limit: NonZeroUsize) -> Self {
        self.visible_tool_text = Some(limit);
        self
    }

    /// Maximum calls in the task budget. This does not grant tool authority.
    #[must_use]
    pub fn calls(self) -> u8 {
        self.calls
    }

    /// Exact optional SDK output-token parameter per inference, not a turn-wide limit.
    #[must_use]
    pub fn output_tokens(self) -> Option<NonZeroU64> {
        self.output_tokens
    }

    /// UTF-8 projection limit, independent of output tokens.
    #[must_use]
    pub fn visible_tool_text_limit(self) -> Option<NonZeroUsize> {
        self.visible_tool_text
    }

    /// The same ceiling can bound the host's child admission keys.
    #[must_use]
    pub fn inferences(self) -> u8 {
        self.inferences
    }
}

const MARKER: &str = "[earlier tool output omitted]";

pub(super) fn mask_old_text(
    original: &[Message],
    request: &mut [Message],
    limit: NonZeroUsize,
) -> Option<()> {
    let mut bytes = request
        .iter()
        .filter(|msg| msg.role == Role::Tool)
        .flat_map(|msg| &msg.parts)
        .filter_map(|part| match part {
            Part::ToolResult(result) => Some(&result.parts),
            _ => None,
        })
        .flatten()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.text.len()),
            _ => None,
        })
        .try_fold(0_usize, usize::checked_add)?;
    let newest = original
        .iter()
        .rposition(|message| message.role == Role::Tool);
    for (index, (original, projected)) in original.iter().zip(request).enumerate() {
        if bytes <= limit.get() {
            break;
        }
        if Some(index) == newest || original.role != Role::Tool {
            continue;
        }
        for (original, projected) in original.parts.iter().zip(&mut projected.parts) {
            let (Part::ToolResult(before), Part::ToolResult(after)) = (original, projected) else {
                continue;
            };
            // Eligibility belongs to the whole native result, not a text
            // sibling of protected content or an adapter rewrite.
            if before.is_error
                || before.structured.is_some()
                || before != after
                || !before.parts.iter().all(|part| {
                    matches!(part, Part::Text(text) if text.continuity.is_none() && text.citations.is_empty())
                })
            {
                continue;
            }
            for part in &mut after.parts {
                if let Part::Text(text) = part
                    && text.text.len() > MARKER.len()
                {
                    bytes = bytes.checked_sub(text.text.len().checked_sub(MARKER.len())?)?;
                    MARKER.clone_into(&mut text.text);
                }
                if bytes <= limit.get() {
                    return Some(());
                }
            }
        }
    }
    (bytes <= limit.get()).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use norte_core::{
        CallId, Citation, CitationSource, ContinuityScope, ContinuityToken, MediaKind, MediaPart,
        MediaSource, MimeType, ModelId, ModelRef, ProviderId, TextPart, ToolResultPart, WireFamily,
    };

    fn protected_parts(text: &str) -> Result<[Part; 3], Box<dyn std::error::Error>> {
        let cited = Part::Text(TextPart {
            text: text.to_owned(),
            citations: vec![Citation {
                source: CitationSource::Range { start: 0, end: 1 },
                title: None,
            }],
            continuity: None,
        });
        let media = Part::Media(MediaPart::new(
            MediaKind::Image,
            MediaSource::Inline(vec![1, 2]),
            MimeType::new("image/png")?,
        ));
        let signed = Part::Text(TextPart {
            text: text.to_owned(),
            citations: vec![],
            continuity: Some(ContinuityToken::new(
                WireFamily::new("test.strict")?,
                ContinuityScope::Exact(ModelRef::new(
                    ProviderId::new("test")?,
                    ModelId::new("native")?,
                )),
                1,
                vec![1, 4],
            )),
        });
        Ok([cited, media, signed])
    }

    #[test]
    fn protected_or_changed_sibling_keeps_the_whole_result()
    -> Result<(), Box<dyn std::error::Error>> {
        let [cited, media, signed] = protected_parts("protected")?;
        for (before, after) in [
            (cited.clone(), cited),
            (media.clone(), media),
            (signed.clone(), signed),
            (Part::text("original"), Part::text("replacement")),
        ] {
            // Masking the first plain part would meet the budget but alter
            // the same call's protected or adapter-transformed result.
            let id = CallId::new();
            let group = |sibling| {
                let mut result = ToolResultPart::text(id, "é".repeat(40));
                result.parts.push(sibling);
                Message::tool(vec![result])
            };
            let latest = Message::tool(vec![ToolResultPart::text(CallId::new(), "latest")]);
            let original = [group(before), latest.clone()];
            let expected = [group(after), latest];
            let mut request = expected.clone();
            let limit = NonZeroUsize::new(64).ok_or("limit")?;
            assert_eq!(mask_old_text(&original, &mut request, limit), None);
            assert_eq!(request, expected);
        }
        Ok(())
    }

    #[test]
    fn only_plain_original_text_is_eligible() -> Result<(), Box<dyn std::error::Error>> {
        let text = "é".repeat(40);
        let id = CallId::new();
        let eligible = ToolResultPart::text(id, &text);
        let [citation, media, token] = protected_parts(&text)?;
        let cited = ToolResultPart {
            parts: vec![citation, media],
            ..ToolResultPart::text(CallId::new(), &text)
        };
        let signed_id = CallId::new();
        let signed = ToolResultPart {
            parts: vec![token],
            ..ToolResultPart::text(signed_id, &text)
        };
        let structured = ToolResultPart {
            structured: Some(true.into()),
            ..ToolResultPart::text(CallId::new(), &text)
        };
        let rest = [structured, ToolResultPart::error(CallId::new(), &text)];
        let newest = Message::tool(vec![ToolResultPart::text(CallId::new(), &text)]);
        let original = [
            Message::tool(vec![eligible.clone(), cited.clone(), signed.clone()]),
            Message::tool(rest.to_vec()),
            newest.clone(),
        ];
        // Simulate an SDK-authorized capability downgrade: even if the
        // projected text has no token, the original's token protects it here.
        let downgraded = ToolResultPart::text(signed_id, &text);
        let mut request = [
            Message::tool(vec![eligible, cited.clone(), downgraded.clone()]),
            original.get(1).ok_or("missing prior group")?.clone(),
            newest.clone(),
        ];
        assert_eq!(
            mask_old_text(
                &original,
                &mut request,
                NonZeroUsize::new(440).ok_or("limit")?
            ),
            Some(())
        );
        assert_eq!(
            request,
            [
                Message::tool(vec![
                    ToolResultPart::text(id, MARKER),
                    cited.clone(),
                    downgraded
                ]),
                Message::tool(rest.to_vec()),
                newest,
            ]
        );
        assert_eq!(
            original.first(),
            Some(&Message::tool(vec![
                ToolResultPart::text(id, text),
                cited,
                signed
            ]))
        );
        Ok(())
    }
}
