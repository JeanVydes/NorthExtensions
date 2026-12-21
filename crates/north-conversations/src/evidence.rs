//! Typed metadata stored alongside an unchanged native message.

use norte_core::CallId;
use north_inference_api::ContinuityProof;
use north_tools::ToolId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Disclosure provenance for one native tool result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDisclosure {
    /// Native call to which the result belongs.
    pub call: CallId,
    /// Original provider identity, or none for a locally generated error.
    pub tool: Option<ToolId>,
}

/// Bounded disclosure records, with unique call identities.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<ToolDisclosure>", into = "Vec<ToolDisclosure>")]
pub struct ToolDisclosures(Vec<ToolDisclosure>);

impl ToolDisclosures {
    /// The recorded disclosures in message order.
    pub fn iter(&self) -> impl Iterator<Item = &ToolDisclosure> {
        self.0.iter()
    }
}

impl TryFrom<Vec<ToolDisclosure>> for ToolDisclosures {
    type Error = &'static str;

    fn try_from(value: Vec<ToolDisclosure>) -> Result<Self, Self::Error> {
        let mut ids = BTreeSet::new();
        if value.len() > 256 || value.iter().any(|entry| !ids.insert(entry.call)) {
            return Err("invalid tool disclosure evidence");
        }
        Ok(Self(value))
    }
}

impl From<ToolDisclosures> for Vec<ToolDisclosure> {
    fn from(value: ToolDisclosures) -> Self {
        value.0
    }
}

/// Optional host evidence associated with one message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageEvidence {
    /// North's proof for native continuity tokens in this message.
    pub continuity: Option<ContinuityProof>,
    /// Original identities for tool results in this message.
    pub disclosures: ToolDisclosures,
}

impl MessageEvidence {
    /// Whether this message has no additional metadata.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.continuity.is_none() && self.disclosures.iter().next().is_none()
    }
}
