//! Pure context-budget snapshot emission derived from binding caps and committed history.

use super::RunState;
use crate::observe::{BudgetConfidence, ObservationEvent};
use crate::service::RunContext;
use norte_core::Role;
use north_agents::ResolvedAgent;

/// Emits a [`ObservationEvent::ContextBudgetUpdated`] event using exact provider
/// usage when aligned to the active model/segment, otherwise a byte-based estimate.
pub(super) fn emit(
    context: &RunContext,
    resolved: &ResolvedAgent,
    state: &RunState,
    source: &'static str,
) {
    let caps = &resolved.binding().capabilities;
    let limit_tokens = caps.max_context().or_else(|| caps.max_input());
    let min_idx = usize::try_from(state.snapshot.transition_seed_messages).unwrap_or(usize::MAX);
    let exact_used = state
        .messages
        .iter()
        .enumerate()
        .skip(min_idx)
        .rev()
        .find_map(|(_, msg)| {
            if msg.role != Role::Assistant {
                return None;
            }
            let origin = msg.origin.as_ref()?;
            if origin.model != resolved.binding().model {
                return None;
            }
            let input = origin.usage.input_tokens?;
            Some(input.saturating_add(origin.usage.output_tokens.unwrap_or(0)))
        });
    let (used_tokens, confidence) = match (limit_tokens, exact_used) {
        (None, Some(used)) => (Some(used), BudgetConfidence::Unavailable),
        (None, None) => (
            Some(estimate(resolved, state)),
            BudgetConfidence::Unavailable,
        ),
        (Some(_), Some(used)) => (Some(used), BudgetConfidence::Exact),
        (Some(_), None) => (Some(estimate(resolved, state)), BudgetConfidence::Estimated),
    };
    let remaining_tokens = match (limit_tokens, used_tokens) {
        (Some(limit), Some(used)) => Some(limit.saturating_sub(used)),
        _ => None,
    };
    let percent_used = match (limit_tokens, used_tokens) {
        (Some(limit), Some(used)) if limit > 0 => {
            let scaled = u128::from(used)
                .saturating_mul(100)
                .checked_div(u128::from(limit))
                .unwrap_or(0);
            Some(u16::try_from(scaled).unwrap_or(u16::MAX))
        }
        _ => None,
    };
    context.record.emit(ObservationEvent::ContextBudgetUpdated {
        used_tokens,
        limit_tokens,
        remaining_tokens,
        percent_used,
        confidence,
        source,
    });
}

fn estimate(resolved: &ResolvedAgent, state: &RunState) -> u64 {
    let instr = resolved.definition().instructions.as_str().len();
    let total_bytes = state.history_bytes.saturating_add(instr);
    u64::try_from(total_bytes)
        .unwrap_or(u64::MAX)
        .checked_div(4)
        .unwrap_or(0)
}
