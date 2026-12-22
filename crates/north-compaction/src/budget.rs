//! Effective context-budget calculation.
//!
//! Distinguishes authoritative provider-reported `Usage`, exact token counts
//! (when a future host exposes `TokenCounter`), conservative non-exact
//! estimates, and unknown model capacity. Never presents a heuristic estimate
//! as exact and never assumes a universal `chars / 4` ratio.

use crate::config::CompactionConfig;
use norte_core::{Message, Part, Usage};
use north_agent_loop::{BudgetMeasurement, ContextBudgetSnapshot, ContextPrepareRequest};

/// Evaluates the effective context budget for `request`.
///
/// Accounts for:
/// - Model `max_context` (capped by `host_context_ceiling` when set).
/// - Generation output reservation (requested `max_output_tokens`, model
///   `max_output`, or `default_output_reserve`).
/// - Explicit reasoning reservation (`ReasoningRequest::Budget`).
/// - System and agent instructions bytes.
/// - Active tool declarations/schemas bytes.
/// - Active message payloads, tool calls/results, multimodal parts, provider
///   continuity overhead, and per-message structural framing.
/// - Prior observed provider `Usage` (`input_tokens + output_tokens`), keeping
///   conservative fallback for unobserved or newly appended messages.
#[must_use]
pub fn evaluate_budget(
    config: &CompactionConfig,
    request: &ContextPrepareRequest,
) -> ContextBudgetSnapshot {
    let model_context = request.binding.capabilities.max_context();
    let context_window = match (model_context, config.host_context_ceiling) {
        (Some(model), Some(ceiling)) => Some(model.min(ceiling)),
        (Some(model), None) => Some(model),
        (None, Some(ceiling)) => Some(ceiling),
        (None, None) => None,
    };
    let reserved_output = request
        .output_reserve
        .or_else(|| request.binding.capabilities.max_output())
        .unwrap_or(config.default_output_reserve);
    let reserved_reasoning = request.reasoning_reserve.unwrap_or(0);
    let effective_input_budget = context_window.map(|window| {
        window
            .saturating_sub(reserved_output)
            .saturating_sub(reserved_reasoning)
    });

    let estimated = estimate_request_tokens(config, request);
    let (current_input_tokens, measurement) = if context_window.is_none() {
        (estimated, BudgetMeasurement::UnknownCapacity)
    } else if let Some(observed) = observed_tokens(request.last_usage.as_ref()) {
        // Use the larger of authoritative observed usage and conservative
        // estimate so newly appended messages or tool schemas after the last
        // inference are never undercounted.
        if observed >= estimated {
            (observed, BudgetMeasurement::Observed)
        } else {
            (estimated, BudgetMeasurement::ConservativeEstimate)
        }
    } else {
        (estimated, BudgetMeasurement::ConservativeEstimate)
    };

    let utilization_bps = effective_input_budget.and_then(|budget| {
        if budget == 0 {
            return Some(10_000);
        }
        let scaled = u128::from(current_input_tokens)
            .saturating_mul(10_000)
            .checked_div(u128::from(budget))?;
        Some(u32::try_from(scaled.min(10_000)).unwrap_or(10_000))
    });

    ContextBudgetSnapshot {
        context_window,
        reserved_output,
        reserved_reasoning,
        effective_input_budget,
        current_input_tokens,
        measurement,
        utilization_bps,
        post_transition_input_tokens: None,
    }
}

/// Conservatively estimates input tokens for a slice of messages plus fixed
/// prompt overhead (never claimed as exact).
#[must_use]
pub fn estimate_messages_tokens(
    config: &CompactionConfig,
    instructions_bytes: usize,
    tools_bytes: usize,
    messages: &[Message],
) -> u64 {
    let divisor = config.conservative_bytes_per_token.get();
    let fixed_bytes = (instructions_bytes as u64).saturating_add(tools_bytes as u64);
    let mut tokens =
        div_ceil(fixed_bytes, divisor).saturating_add(config.per_message_overhead_tokens);
    for message in messages {
        tokens = tokens
            .saturating_add(config.per_message_overhead_tokens)
            .saturating_add(estimate_message_tokens(config, message));
    }
    tokens
}

fn estimate_request_tokens(config: &CompactionConfig, request: &ContextPrepareRequest) -> u64 {
    estimate_messages_tokens(
        config,
        request.instructions_bytes,
        request.tools_bytes,
        &request.messages,
    )
}

fn estimate_message_tokens(config: &CompactionConfig, message: &Message) -> u64 {
    let divisor = config.conservative_bytes_per_token.get();
    let mut total = 0_u64;
    for part in &message.parts {
        match part {
            Part::Text(p) => {
                total = total.saturating_add(div_ceil(p.text.len() as u64, divisor));
                if p.continuity.is_some() {
                    total = total.saturating_add(64);
                }
            }
            Part::Reasoning(p) => {
                total = total.saturating_add(div_ceil(p.text.len() as u64, divisor));
                if p.continuity.is_some() {
                    total = total.saturating_add(64);
                }
            }
            Part::Media(_) => {
                total = total.saturating_add(config.multimodal_part_tokens);
            }
            Part::ToolCall(p) => {
                let bytes = serde_json::to_vec(&p.arguments).map_or(0_u64, |b| b.len() as u64);
                total = total
                    .saturating_add(div_ceil(
                        bytes.saturating_add(p.name.as_str().len() as u64),
                        divisor,
                    ))
                    .saturating_add(16);
                if p.continuity.is_some() {
                    total = total.saturating_add(64);
                }
            }
            Part::ToolResult(p) => {
                let bytes = serde_json::to_vec(p).map_or(0_u64, |b| b.len() as u64);
                total = total
                    .saturating_add(div_ceil(bytes, divisor))
                    .saturating_add(8);
            }
            _ => {
                let bytes = serde_json::to_vec(part).map_or(0_u64, |b| b.len() as u64);
                total = total.saturating_add(div_ceil(bytes, divisor));
            }
        }
    }
    total
}

fn observed_tokens(usage: Option<&Usage>) -> Option<u64> {
    let usage = usage?;
    // Per Norte Usage contract, cache_read_tokens and cache_write_tokens are
    // already included inside input_tokens, and reasoning_tokens /
    // audio_output_tokens are accounted inside output_tokens; audio_input_tokens
    // may be reported separately depending on provider, so keep conservative
    // estimate comparison in evaluate_budget.
    let input = usage.input_tokens?;
    Some(input.saturating_add(usage.output_tokens.unwrap_or(0)))
}

fn div_ceil(numerator: u64, denominator: u64) -> u64 {
    numerator.div_ceil(denominator.max(1))
}

/// Converts a floating threshold in `(0, 1]` into integer basis points.
#[must_use]
pub fn threshold_bps(threshold: f64) -> u32 {
    let scaled = (threshold * 10_000.0).round().clamp(1.0, 10_000.0);
    // Value is clamped to [1.0, 10_000.0].
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 1..=10_000"
    )]
    {
        scaled as u32
    }
}

/// Whether `snapshot` has reached or exceeded `threshold_bps`.
#[must_use]
pub fn reached(snapshot: &ContextBudgetSnapshot, threshold_bps: u32) -> bool {
    snapshot
        .utilization_bps
        .is_some_and(|bps| bps >= threshold_bps)
}
