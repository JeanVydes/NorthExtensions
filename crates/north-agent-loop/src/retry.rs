//! Typed transient inference retry classification and bounded backoff.
//!
//! Only transient provider/transport failures are eligible for retry. Permanent
//! quota, authentication, permission, request-shape, and content-filter errors
//! fail immediately. Provider `transport_retries` reported on errors count
//! against the loop's retry budget so retries are not multiplied across
//! consecutive failures. The official North daemon disables SDK transport
//! retries via `TransportPolicy::without_retries()`; custom `InferenceService`
//! implementations are not pre-bounded by `InferenceRequest` and must not
//! retry silently beyond the loop's policy.

use crate::limits::LoopLimits;
use crate::observe::RetryReason;
use norte_core::ProviderErrorKind;
use north_inference_api::InferenceError;
use std::time::Duration;

/// Decision to wait and retry one transient inference failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RetryDecision {
    pub(crate) reason: RetryReason,
    pub(crate) delay: Duration,
    pub(crate) spent: u32,
}

/// Classifies an inference failure against the configured retry policy and
/// remaining execution budget.
pub(crate) fn classify(
    error: &InferenceError,
    prior_retries: u32,
    remaining_deadline: Duration,
    limits: &LoopLimits,
) -> Option<RetryDecision> {
    let provider = error.provider_error()?;
    let reason = match provider.kind {
        ProviderErrorKind::RateLimited => RetryReason::RateLimited,
        ProviderErrorKind::ModelOverloaded => RetryReason::ModelOverloaded,
        ProviderErrorKind::ServerError => RetryReason::ServerError,
        ProviderErrorKind::Transport => RetryReason::Transport,
        _ => return None,
    };
    let effective_attempts = prior_retries.saturating_add(provider.transport_retries);
    if effective_attempts >= limits.max_retries {
        return None;
    }
    let shift = prior_retries.min(16);
    let factor = 1_u32.checked_shl(shift).unwrap_or(u32::MAX);
    let exp_delay = limits.retry_base_delay.saturating_mul(factor);
    if provider
        .retry_after
        .is_some_and(|hint| hint > limits.retry_max_delay)
    {
        return None;
    }
    let hinted = provider
        .retry_after
        .map_or(exp_delay, |hint| exp_delay.max(hint));
    let delay = hinted.min(limits.retry_max_delay);
    if delay >= remaining_deadline {
        return None;
    }
    Some(RetryDecision {
        reason,
        delay,
        spent: effective_attempts.checked_add(1)?,
    })
}
