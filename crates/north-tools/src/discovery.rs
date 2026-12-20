//! Bounded discovery resources for tool providers.

use crate::error::{DiscoveryLimit, DiscoveryResource, ToolCompositionError};
use norte_core::ToolSpec;
use std::time::Duration;

/// Bounds applied while consulting providers.
///
/// The wait bounds each provider call. Counts and declaration bytes bound the
/// retained snapshot. Schema *expansion* is owned by the Norte SDK
/// (`AnyFunction::spec`); these limits measure the already-expanded
/// declaration and therefore bound storage, not expansion cost.
#[derive(Clone, Copy, Debug)]
pub struct DiscoveryLimits {
    wait: Duration,
    providers: usize,
    provider_contributions: usize,
    contributions: usize,
    groups: usize,
    declaration_bytes: usize,
}

impl Default for DiscoveryLimits {
    fn default() -> Self {
        Self {
            wait: Duration::from_secs(30),
            providers: 64,
            provider_contributions: 256,
            contributions: 1024,
            groups: 64,
            declaration_bytes: 8 * 1024 * 1024,
        }
    }
}

impl DiscoveryLimits {
    /// How long one provider may take to answer.
    #[must_use]
    pub fn wait(&self) -> Duration {
        self.wait
    }

    /// Replaces the per-provider wait.
    #[must_use]
    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// Maximum providers consulted.
    #[must_use]
    pub fn providers(&self) -> usize {
        self.providers
    }

    /// Maximum contributions from one provider.
    #[must_use]
    pub fn provider_contributions(&self) -> usize {
        self.provider_contributions
    }

    /// Maximum contributions in the whole snapshot.
    #[must_use]
    pub fn contributions(&self) -> usize {
        self.contributions
    }

    /// Maximum group labels per tool.
    #[must_use]
    pub fn groups(&self) -> usize {
        self.groups
    }

    /// Maximum aggregate declaration bytes.
    #[must_use]
    pub fn declaration_bytes(&self) -> usize {
        self.declaration_bytes
    }

    /// Enforces one bound.
    ///
    /// # Errors
    /// Returns the typed discovery-limit error when the value exceeds it.
    pub(super) fn check(
        &self,
        resource: DiscoveryResource,
        value: usize,
    ) -> Result<(), ToolCompositionError> {
        let limit = match resource {
            DiscoveryResource::Providers => self.providers,
            DiscoveryResource::ProviderContributions => self.provider_contributions,
            DiscoveryResource::Contributions => self.contributions,
            DiscoveryResource::Groups => self.groups,
            DiscoveryResource::DeclarationBytes => self.declaration_bytes,
        };
        if value > limit {
            return Err(ToolCompositionError::DiscoveryLimit(DiscoveryLimit {
                resource,
            }));
        }
        Ok(())
    }
}

/// Retained size of one validated declaration, without allocating a copy.
#[must_use]
pub(super) fn declaration_bytes(spec: &ToolSpec) -> usize {
    let parameters = json_cost(&spec.parameters, 0);
    let declaration = spec
        .declaration
        .as_ref()
        .map_or(0_usize, |value| json_cost(value, 0));
    spec.name
        .as_str()
        .len()
        .saturating_add(spec.description.len())
        .saturating_add(parameters)
        .saturating_add(declaration)
}

/// Bounded structural cost of one JSON value; depth is explicitly capped.
#[allow(
    clippy::disallowed_types,
    reason = "ToolSpec parameters are the SDK-owned JSON schema representation"
)]
fn json_cost(value: &serde_json::Value, depth: u8) -> usize {
    if depth > 64 {
        return usize::MAX;
    }
    match value {
        serde_json::Value::Null | serde_json::Value::Bool(_) => 8,
        serde_json::Value::Number(_) => 32,
        serde_json::Value::String(text) => text.len().saturating_add(2),
        serde_json::Value::Array(items) => items.iter().fold(2_usize, |total, item| {
            total.saturating_add(json_cost(item, depth.saturating_add(1)))
        }),
        serde_json::Value::Object(fields) => fields.iter().fold(2_usize, |total, (key, item)| {
            total
                .saturating_add(key.len())
                .saturating_add(json_cost(item, depth.saturating_add(1)))
        }),
    }
}
