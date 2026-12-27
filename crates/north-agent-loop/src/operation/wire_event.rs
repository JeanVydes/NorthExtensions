//! Domain-to-wire projection for compaction observation events.
use norte_core::Usage;
use north_agent_loop_contract::{WireEvent, WireUsage};
use north_conversations::SegmentId;

pub(super) fn project_compacted(
    from_segment: SegmentId,
    to_segment: SegmentId,
    covered_messages: usize,
    strategy: crate::ContextStrategyKind,
    compaction_usage: Option<&Usage>,
) -> WireEvent {
    WireEvent::ContextCompacted {
        from_segment: from_segment.to_string(),
        to_segment: to_segment.to_string(),
        covered_messages,
        strategy: match strategy {
            crate::ContextStrategyKind::Boundary => "boundary",
            crate::ContextStrategyKind::Background => "background",
            crate::ContextStrategyKind::Manual => "manual",
        }
        .to_owned(),
        compaction_usage: compaction_usage.map(|u| WireUsage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            reasoning_tokens: u.reasoning_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            audio_input_tokens: u.audio_input_tokens,
            audio_output_tokens: u.audio_output_tokens,
            extension: u.extension.clone(),
        }),
    }
}
