//! Effective context-budget calculation.
//!
//! Distinguishes authoritative provider-reported `Usage` (+ post-inference
//! appended delta), exact token counts (when a host exposes `TokenCounter`),
//! conservative non-exact estimates, and unknown model capacity. Respects
//! `max_input`, overlapping reasoning/output reserves, recursive multimodal
//! parts inside `ToolResult`, and host continuity-object bounds (CACHE-R04).

use crate::config::CompactionConfig;
use norte_core::{Feature, Message, Part, Usage};
use north_agent_loop::{BudgetMeasurement, ContextBudgetSnapshot, ContextPrepareRequest};

const MAX_PART_DEPTH: usize = 64;

/// Evaluates the effective context budget for `request`.
#[must_use]
pub fn evaluate_budget(
    config: &CompactionConfig,
    request: &ContextPrepareRequest,
) -> ContextBudgetSnapshot {
    let caps = &request.binding.capabilities;
    let model_context = caps.max_context();
    let context_window = match (model_context, config.host_context_ceiling) {
        (Some(model), Some(ceiling)) => Some(model.min(ceiling)),
        (Some(model), None) => Some(model),
        (None, Some(ceiling)) => Some(ceiling),
        (None, None) => None,
    };
    let reserved_output = request.output_reserve.unwrap_or_else(|| {
        caps.max_output()
            .map_or(config.default_output_reserve, |model_max| {
                model_max.min(config.default_output_reserve)
            })
    });
    let output_includes_reasoning = caps.features().contains(&Feature::OutputIncludesReasoning);
    let raw_reasoning = request.reasoning_reserve.unwrap_or(0);
    // Avoid double-subtracting reasoning when provider max_output already covers it.
    let reserved_reasoning = if output_includes_reasoning {
        raw_reasoning.saturating_sub(reserved_output)
    } else {
        raw_reasoning
    };
    let effective_input_budget = context_window.map(|window| {
        let base = window
            .saturating_sub(reserved_output)
            .saturating_sub(reserved_reasoning);
        caps.max_input().map_or(base, |limit| base.min(limit))
    });

    let estimated = estimate_request_tokens(config, request);
    let (current_input_tokens, measurement) = if context_window.is_none() {
        (estimated, BudgetMeasurement::UnknownCapacity)
    } else if let Some(observed) = observed_with_delta(config, request) {
        if request.last_usage_message_count.is_some() || observed >= estimated {
            (observed, BudgetMeasurement::Observed)
        } else {
            (estimated, BudgetMeasurement::ConservativeEstimate)
        }
    } else {
        (estimated, BudgetMeasurement::ConservativeEstimate)
    };

    let token_bps =
        effective_input_budget.and_then(|budget| ratio_bps(current_input_tokens, budget));
    let continuity_bps = continuity_utilization_bps(request);
    let utilization_bps = match (token_bps, continuity_bps) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        // Only trigger on continuity pressure when approaching the host cap (CACHE-R04).
        (None, Some(b)) if b >= 7_000 => Some(b),
        _ => None,
    };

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

/// Utilization in basis points of host continuity-object capacity (CACHE-R04).
#[must_use]
pub fn continuity_utilization_bps(request: &ContextPrepareRequest) -> Option<u32> {
    if request.continuity_token_count == 0 {
        return None;
    }
    ratio_bps(
        request.continuity_token_count as u64,
        request.max_continuity_tokens as u64,
    )
}

fn ratio_bps(current: u64, limit: u64) -> Option<u32> {
    if limit == 0 {
        return Some(10_000);
    }
    let scaled = u128::from(current)
        .saturating_mul(10_000)
        .checked_div(u128::from(limit))?;
    Some(u32::try_from(scaled.min(10_000)).unwrap_or(10_000))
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
    let mut total = 0_u64;
    for part in &message.parts {
        total = total.saturating_add(estimate_part_tokens(config, part, 0));
    }
    total
}

fn estimate_part_tokens(config: &CompactionConfig, part: &Part, depth: usize) -> u64 {
    if depth > MAX_PART_DEPTH {
        return 64;
    }
    let divisor = config.conservative_bytes_per_token.get();
    match part {
        Part::Text(p) => {
            let cites = encoded_bytes(&p.citations);
            let mut n = div_ceil((p.text.len() as u64).saturating_add(cites), divisor);
            if p.continuity.is_some() {
                n = n.saturating_add(64);
            }
            n
        }
        Part::Reasoning(p) => {
            let mut n = div_ceil(p.text.len() as u64, divisor);
            if p.continuity.is_some() {
                n = n.saturating_add(64);
            }
            n
        }
        Part::Media(_) => config.multimodal_part_tokens,
        Part::ToolCall(p) => {
            let args = encoded_bytes(&p.arguments);
            let name_and_id = (p.name.as_str().len() as u64).saturating_add(36);
            let mut n = div_ceil(args.saturating_add(name_and_id), divisor).saturating_add(16);
            if p.continuity.is_some() {
                n = n.saturating_add(64);
            }
            n
        }
        Part::ToolResult(p) => {
            let mut n = 8_u64;
            for nested in &p.parts {
                n = n.saturating_add(estimate_part_tokens(
                    config,
                    nested,
                    depth.saturating_add(1),
                ));
            }
            if let Some(structured) = &p.structured {
                let bytes = encoded_bytes(structured);
                n = n.saturating_add(div_ceil(bytes, divisor));
            }
            n
        }
        other => {
            let bytes = encoded_bytes(other);
            let mut n = div_ceil(bytes, divisor);
            if other.continuity().is_some() {
                n = n.saturating_add(64);
            }
            n
        }
    }
}

fn observed_with_delta(config: &CompactionConfig, request: &ContextPrepareRequest) -> Option<u64> {
    let base = observed_tokens(request.last_usage.as_ref())?;
    let delta_slice = request
        .last_usage_message_count
        .and_then(|count| request.messages.get(count..))
        .unwrap_or(&[]);
    let mut delta = 0_u64;
    for msg in delta_slice {
        delta = delta
            .saturating_add(config.per_message_overhead_tokens)
            .saturating_add(estimate_message_tokens(config, msg));
    }
    Some(base.saturating_add(delta))
}

fn observed_tokens(usage: Option<&Usage>) -> Option<u64> {
    let usage = usage?;
    let input = usage.input_tokens?;
    Some(input.saturating_add(usage.output_tokens.unwrap_or(0)))
}

fn encoded_bytes<T: serde::Serialize + ?Sized>(value: &T) -> u64 {
    north_domain::encoded_len(value).map_or(0, |bytes| u64::try_from(bytes).unwrap_or(u64::MAX))
}

fn div_ceil(numerator: u64, denominator: u64) -> u64 {
    numerator.div_ceil(denominator.max(1))
}

/// Converts a floating threshold in `(0, 1]` into integer basis points.
#[must_use]
pub fn threshold_bps(threshold: f64) -> u32 {
    let scaled = (threshold * 10_000.0).round().clamp(1.0, 10_000.0);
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
