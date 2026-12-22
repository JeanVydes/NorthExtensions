//! Budget calculation invariants (`C9-R01`, `C9-R02`): dedicated `max_input`,
//! `OutputIncludesReasoning` overlap avoidance, post-usage delta messages, and
//! nested media inside `Part::ToolResult`.

mod support;

use norte_core::{
    CallId, Feature, GenerationCapabilities, GenerationSupport, MediaKind, MediaMetadata,
    MediaPart, MediaSource, Message, MimeType, ModelId, ModelRef, ParameterSupport, Part,
    ProviderId, SupportedParam, ToolResultPart,
};
use north_compaction::{CompactionConfig, evaluate_budget};
use north_conversations::{ConversationId, ItemId, SegmentId};
use north_inference_api::BindingDescriptor;
use north_selection::BindingAlias;
use support::R;

#[test]
fn c9_r01_r02_max_input_reasoning_overlap_delta_and_nested_media_budget() -> R {
    let caps = GenerationCapabilities::builder()
        .max_context(10_000)
        .max_input(2_000)
        .max_output(1_000)
        .feature(Feature::OutputIncludesReasoning)
        .generation(
            GenerationSupport::builder()
                .supported(SupportedParam::MaxOutputTokens)
                .build(),
        )
        .build()?;
    let binding = BindingDescriptor {
        alias: BindingAlias::new("cap-test")?,
        model: ModelRef::new(ProviderId::new("openai")?, ModelId::new("m1")?),
        capabilities: caps,
    };
    assert_eq!(
        binding
            .capabilities
            .generation()
            .support(SupportedParam::MaxOutputTokens),
        ParameterSupport::Supported
    );

    let cfg = CompactionConfig::default();
    let conv = ConversationId::generate();
    let mut msgs: Vec<Message> = (0..4)
        .map(|i| {
            let body = format!("turn-{i} {}", "x".repeat(20));
            if i % 2 == 0 {
                Message::user(body)
            } else {
                Message::assistant(body)
            }
        })
        .collect();
    let mut ids: Vec<ItemId> = (0..4).map(|_| ItemId::generate()).collect();
    msgs.push(Message::tool(vec![ToolResultPart {
        call_id: CallId::new(),
        parts: vec![Part::Media(MediaPart {
            kind: MediaKind::Image,
            mime: MimeType::new("image/png")?,
            source: MediaSource::Inline(vec![7_u8; 400]),
            metadata: MediaMetadata::default(),
        })],
        structured: None,
        is_error: false,
    }]));
    ids.push(ItemId::generate());

    let mut req = support::make_request(
        conv,
        SegmentId::root(conv),
        binding,
        msgs,
        ids,
        Some(support::usage(Some(500), Some(40))),
    );
    req.output_reserve = Some(400);
    req.reasoning_reserve = Some(300);
    req.last_usage_message_count = Some(4);

    let snap = evaluate_budget(&cfg, &req);
    assert_eq!(snap.effective_input_budget, Some(2_000));
    let shared_caps = GenerationCapabilities::builder()
        .max_context(2_000)
        .max_output(1_000)
        .feature(Feature::OutputIncludesReasoning)
        .build()?;
    let mut shared_req = req.clone();
    shared_req.binding.capabilities = shared_caps;
    assert_eq!(
        evaluate_budget(&cfg, &shared_req).effective_input_budget,
        Some(1_600)
    );
    assert!(
        snap.current_input_tokens > 550,
        "expected delta estimate to fold nested media: {}",
        snap.current_input_tokens
    );
    Ok(())
}
