//! Estimative hard input bound applied when no context manager is installed.

use crate::LoopError;
use norte_core::Message;

/// Conservative bytes-per-token divisor for the estimative hard bound.
const ESTIMATE_BYTES_PER_TOKEN: u64 = 2;
/// Fixed per-message framing overhead in estimated tokens.
const ESTIMATE_MESSAGE_OVERHEAD: u64 = 16;

fn estimate_tokens(messages: &[Message]) -> u64 {
    messages.iter().fold(0_u64, |total, message| {
        let bytes = serde_json::to_vec(message).map_or(0, |encoded| encoded.len());
        let tokens = u64::try_from(bytes)
            .unwrap_or(u64::MAX)
            .div_ceil(ESTIMATE_BYTES_PER_TOKEN);
        total
            .saturating_add(tokens)
            .saturating_add(ESTIMATE_MESSAGE_OVERHEAD)
    })
}

/// Enforces an **estimative** hard input bound and the host continuity bound
/// even when no [`crate::context_manager::ContextManager`] is installed.
///
/// Without an exact token counter this is never a guarantee that the provider
/// accepts the request: it combines authoritative observed usage (when it
/// matches the current model), a conservative estimate for messages appended
/// since, and a full conservative estimate when nothing was observed. It also
/// applies a declared `max_input` when `max_context` is unknown.
pub(super) fn enforce_hard_bounds_without_manager(
    request: &crate::context_manager::ContextPrepareRequest,
) -> Result<(), LoopError> {
    if request.continuity_token_count > request.max_continuity_tokens {
        return Err(LoopError::HistoryLimit);
    }
    let caps = &request.binding.capabilities;
    let reserved_output = request.output_reserve.unwrap_or(0);
    let reserved_reasoning = if caps
        .features()
        .contains(&norte_core::Feature::OutputIncludesReasoning)
    {
        0
    } else {
        request.reasoning_reserve.unwrap_or(0)
    };
    let from_window = caps.max_context().map(|window| {
        window
            .saturating_sub(reserved_output)
            .saturating_sub(reserved_reasoning)
    });
    let effective = match (from_window, caps.max_input()) {
        (Some(window), Some(input)) => window.min(input),
        (Some(bound), None) | (None, Some(bound)) => bound,
        (None, None) => return Ok(()),
    };
    let fixed = u64::try_from(
        request
            .instructions_bytes
            .saturating_add(request.tools_bytes),
    )
    .unwrap_or(u64::MAX)
    .div_ceil(ESTIMATE_BYTES_PER_TOKEN);
    let observed = request
        .last_usage
        .as_ref()
        .zip(request.last_usage_message_count)
        .and_then(|(usage, count)| {
            let input = usage.input_tokens?;
            let delta = request.messages.get(count..).map_or(0, estimate_tokens);
            Some(
                input
                    .saturating_add(usage.output_tokens.unwrap_or(0))
                    .saturating_add(delta),
            )
        });
    let current =
        observed.unwrap_or_else(|| estimate_tokens(&request.messages).saturating_add(fixed));
    if current > effective {
        return Err(LoopError::HistoryLimit);
    }
    Ok(())
}
