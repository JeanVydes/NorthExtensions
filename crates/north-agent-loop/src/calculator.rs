//! A single host-granted tool. Its wire schema and decoder share one type.

use crate::LoopError;
use arguments::Factors;
use norte_core::{ToolCallPart, ToolKind, ToolName, ToolResultPart, ToolSpec};

#[expect(
    clippy::disallowed_macros,
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "Schemars generates the JSON Schema internally; handwritten arguments remain typed."
)]
mod arguments {
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Factors {
        pub(super) left: i32,
        pub(super) right: i32,
    }
}

/// Exact integer multiplication with a live, host-owned admission check.
///
/// The host supplies a bounded, synchronous check of the effective grant.
/// A successful check admits only this calculation. A later revocation
/// rejects future uses, not an already admitted calculation or its parent.
pub struct Calculator<G> {
    authorized: G,
}

impl<G: Fn() -> bool> Calculator<G> {
    /// Bind the grant check without evaluating or caching its decision.
    pub fn new(authorized: G) -> Self {
        Self { authorized }
    }

    pub(crate) fn calculate<E>(
        &self,
        spec: &ToolSpec,
        call: &ToolCallPart,
    ) -> Result<ToolResultPart, LoopError<E>> {
        if spec.name != call.name {
            return Err(LoopError::UnknownTool);
        }
        let Factors { left, right } = spec
            .parse(&call.arguments)
            .map_err(|_| LoopError::Arguments)?;
        if !(self.authorized)() {
            return Err(LoopError::Denied);
        }
        // Widen before multiplying: every i32 product fits in i64.
        let product = i64::from(left)
            .checked_mul(i64::from(right))
            .ok_or(LoopError::Arguments)?;
        Ok(ToolResultPart::text(call.call_id, product.to_string()))
    }
}

pub(crate) fn spec<E>() -> Result<ToolSpec, LoopError<E>> {
    Ok(ToolSpec {
        name: ToolName::new("multiply").map_err(|_| LoopError::Declaration)?,
        description: "Multiply two signed 32-bit integers exactly.".into(),
        kind: ToolKind::Function,
        parameters: schemars::schema_for!(Factors).into(),
        declaration: None,
    })
}
