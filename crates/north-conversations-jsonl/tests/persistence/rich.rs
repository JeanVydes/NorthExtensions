//! Rich native message fixture covering every Norte part and origin field.

use super::common::Check;
use norte_core::{
    CacheClass, CallId, Citation, CitationSource, ContinuityScope, ContinuityToken, ExtensionPart,
    FinishReason, GenerationId, MediaKind, MediaPart, MediaSource, Message, MessageOrigin,
    MessageStatus, ModelId, ModelRef, Part, ProviderId, ProviderTool, ProviderToolCallPart,
    ProviderToolResultPart, ReasoningPart, ReasoningVisibility, RefusalPart, TextPart,
    ToolCallPart, ToolName, Usage, WireFamily,
};

fn usage() -> Usage {
    let mut usage = Usage::default();
    usage.input_tokens = Some(11);
    usage.output_tokens = Some(7);
    usage.reasoning_tokens = Some(3);
    usage
}

pub(super) fn rich_message() -> Check<Message> {
    let provider = ProviderId::new("provider/with-slash")?;
    let model = ModelId::new("org/model/part_1/part_2")?;
    let model_ref = ModelRef::new(provider, model);
    let token = ContinuityToken::new(
        WireFamily::new("openai.responses")?,
        ContinuityScope::Exact(model_ref.clone()),
        1,
        b"opaque-continuity".to_vec(),
    );
    let call_id = CallId::new();
    let mut text = TextPart::new("héllo 🌍\nsecond line");
    text.continuity = Some(token);
    text.citations = vec![Citation {
        source: CitationSource::Url("https://example.invalid/source".into()),
        title: Some("Source".into()),
    }];
    let arguments = serde_json::from_str(r#"{"left":6,"right":7}"#)?;
    let structured = serde_json::from_str(r#"{"product":42}"#)?;
    let tool_result = norte_core::ToolResultPart {
        call_id,
        parts: vec![Part::Text(TextPart::new("42"))],
        structured: Some(structured),
        is_error: false,
    };
    let origin = MessageOrigin::new(
        model_ref,
        GenerationId::new(),
        FinishReason::ToolCalls,
        usage(),
        MessageStatus::Complete,
    );
    let message = Message::new(
        norte_core::Role::Assistant,
        vec![
            Part::Text(text),
            Part::Reasoning(ReasoningPart {
                visibility: ReasoningVisibility::Summary,
                text: "reasoned".into(),
                continuity: None,
            }),
            Part::Media(MediaPart::new(
                MediaKind::Image,
                MediaSource::Inline(vec![1, 2, 3, 4]),
                "image/png".parse()?,
            )),
            Part::ToolCall(ToolCallPart {
                call_id,
                name: ToolName::new("multiply")?,
                arguments,
                continuity: None,
            }),
            Part::ProviderToolCall(ProviderToolCallPart {
                call_id: CallId::new(),
                tool: ProviderTool {
                    namespace: "vendor".into(),
                    name: "search".into(),
                },
                input: serde_json::from_str(r#"{"q":"x"}"#)?,
                continuity: None,
            }),
            Part::ProviderToolResult(ProviderToolResultPart {
                call_id: CallId::new(),
                tool: ProviderTool {
                    namespace: "vendor".into(),
                    name: "search".into(),
                },
                output: serde_json::from_str(r#""done""#)?,
                citations: Vec::new(),
                continuity: None,
            }),
            Part::Refusal(RefusalPart {
                text: "cannot".into(),
            }),
            Part::Extension(ExtensionPart {
                namespace: "vendor/block".into(),
                data: serde_json::from_str(r#"{"raw":[1,2,3]}"#)?,
            }),
        ],
    )
    .push(Part::ToolResult(tool_result))
    .with_origin(origin)
    .with_cache(CacheClass::Ephemeral);
    Ok(message)
}
