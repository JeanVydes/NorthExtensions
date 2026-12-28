//! Canonical compaction candidate identity, prefix digest, and validation.
//!
//! A background candidate remains valid after legitimate appends AFTER its
//! covered prefix frontier, and is rejected if the covered prefix changed, the
//! active segment transitioned, the conversation binding changed incompatibly,
//! or the compaction policy digest changed.

use crate::config::CompactionConfig;
use crate::error::CompactionError;
use norte_core::{Message, Usage};
use north_agent_loop::{ContextBudgetSnapshot, ContextStrategyKind, ContextTransition};
use north_conversations::{
    ContentRevision, ConversationId, ItemId, MessageEvidence, MessageProvenance, NewMessage,
    OperationId, SegmentId,
};
use sha2::{Digest, Sha256};

/// Canonical SHA-256 fingerprint of a covered conversation prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrefixDigest(pub [u8; 32]);

/// Immutable prepared compaction candidate awaiting application.
#[derive(Clone, Debug)]
pub struct CompactionCandidate {
    /// Idempotent operation identity for `TransitionConversation`.
    pub operation_id: OperationId,
    /// Origin conversation.
    pub conversation: ConversationId,
    /// Origin active segment.
    pub segment_id: SegmentId,
    /// Content revision observed when preparation started.
    pub observed_revision: ContentRevision,
    /// Fresh successor segment identity allocated for this candidate.
    pub successor: SegmentId,
    /// Number of leading messages covered by this candidate.
    pub covered_prefix_len: usize,
    /// Fingerprint of `[0..covered_prefix_len]`, proving prefix stability even
    /// when new messages were appended after `covered_prefix_len`.
    pub prefix_digest: PrefixDigest,
    /// Policy digest at preparation time.
    pub policy_digest: [u8; 32],
    /// Conversation binding alias observed when prepared (`None` for an idle or
    /// busy manual request whose caller did not supply the active loop binding,
    /// distinct from `config.model_binding`).
    pub conversation_binding_alias: Option<String>,
    /// Strategy that created this candidate.
    pub strategy: ContextStrategyKind,
    /// Replacement messages (preserved policy messages + derived summary).
    pub replacement: Vec<NewMessage>,
    /// Approximate retained heap size for bounded candidate storage.
    pub retained_bytes: usize,
    /// Compaction inference usage (separate from ordinary generation usage).
    pub compaction_usage: Option<Usage>,
    /// Budget snapshot at preparation time (with post-transition estimate).
    pub budget: ContextBudgetSnapshot,
}

impl CompactionCandidate {
    /// Validates that this candidate still applies to the live active history,
    /// conversation binding, and policy digest.
    ///
    /// # Errors
    /// Returns [`CompactionError::CandidateStale`] if any prefix, segment,
    /// binding, or policy invariant no longer holds.
    #[allow(
        clippy::too_many_arguments,
        reason = "validates candidate against complete live conversation prefix, binding, and policy"
    )]
    pub fn validate_against(
        &self,
        conversation: ConversationId,
        segment_id: SegmentId,
        items: &[ItemId],
        messages: &[Message],
        provenances: &[MessageProvenance],
        evidence: &[MessageEvidence],
        binding_alias: Option<&str>,
        policy_digest: [u8; 32],
    ) -> Result<(), CompactionError> {
        if self.conversation != conversation
            || self.segment_id != segment_id
            || self.policy_digest != policy_digest
        {
            return Err(CompactionError::CandidateStale);
        }
        if let (Some(expected), Some(actual)) = (&self.conversation_binding_alias, binding_alias)
            && expected != actual
        {
            return Err(CompactionError::CandidateStale);
        }
        if self.covered_prefix_len == 0 || self.covered_prefix_len > messages.len() {
            return Err(CompactionError::CandidateStale);
        }
        let current = compute_prefix_digest(
            conversation,
            segment_id,
            self.covered_prefix_len,
            items,
            messages,
            provenances,
            evidence,
        )?;
        if current != self.prefix_digest {
            return Err(CompactionError::CandidateStale);
        }
        Ok(())
    }

    /// Converts this validated candidate into a [`ContextTransition`] for the
    /// live `expected_revision`.
    #[must_use]
    pub fn into_transition(self, expected_revision: ContentRevision) -> ContextTransition {
        ContextTransition {
            operation_id: self.operation_id,
            expected: expected_revision,
            successor: self.successor,
            covered_prefix_len: self.covered_prefix_len,
            replacement: self.replacement,
            compaction_usage: self.compaction_usage,
            strategy: self.strategy,
            budget: self.budget,
        }
    }
}

/// Computes the canonical framed SHA-256 digest of `[0..prefix_len]`, covering
/// `ItemId`, message bytes, tagged provenance, continuity proof bytes, and full
/// tool disclosure entries (both `call` and `tool`).
///
/// # Errors
/// Returns [`CompactionError::CandidateStale`] or
/// [`CompactionError::InvalidSummary`] on invalid bounds or encoding failure.
pub fn compute_prefix_digest(
    conversation: ConversationId,
    segment_id: SegmentId,
    prefix_len: usize,
    items: &[ItemId],
    messages: &[Message],
    provenances: &[MessageProvenance],
    evidence: &[MessageEvidence],
) -> Result<PrefixDigest, CompactionError> {
    if prefix_len == 0
        || prefix_len > items.len()
        || prefix_len > messages.len()
        || prefix_len > provenances.len()
        || prefix_len > evidence.len()
    {
        return Err(CompactionError::CandidateStale);
    }
    let mut h = Sha256::new();
    h.update(b"north.compaction:prefix:v2");
    h.update(conversation.as_uuid().as_bytes());
    h.update(segment_id.as_uuid().as_bytes());
    h.update((prefix_len as u64).to_be_bytes());
    for idx in 0..prefix_len {
        let (Some(item), Some(message), Some(prov), Some(ev)) = (
            items.get(idx),
            messages.get(idx),
            provenances.get(idx),
            evidence.get(idx),
        ) else {
            return Err(CompactionError::CandidateStale);
        };
        h.update(item.as_uuid().as_bytes());
        let msg_bytes = serde_json::to_vec(message)
            .map_err(|_| CompactionError::InvalidSummary("encode prefix".into()))?;
        hash_bytes(&mut h, &msg_bytes);
        match prov {
            MessageProvenance::User => h.update([0_u8]),
            MessageProvenance::Model => h.update([1_u8]),
            MessageProvenance::Extension {
                extension,
                visibility,
            } => {
                h.update([2_u8]);
                hash_bytes(&mut h, extension.as_str().as_bytes());
                h.update([match visibility {
                    north_conversations::ExtensionVisibility::UserVisible => 1_u8,
                    north_conversations::ExtensionVisibility::ActivityOnly => 2_u8,
                    north_conversations::ExtensionVisibility::Internal => 0_u8,
                }]);
            }
        }
        match &ev.continuity {
            None => h.update([0_u8]),
            Some(_proof) => {
                // ContinuityProof bytes are intentionally opaque in North;
                // presence is hashed here while every ContinuityToken is
                // already covered by `msg_bytes`.
                h.update([1_u8]);
            }
        }
        let disclosures = ev.disclosures.iter().count() as u64;
        h.update(disclosures.to_be_bytes());
        for d in ev.disclosures.iter() {
            hash_bytes(&mut h, d.call.to_string().as_bytes());
            match &d.tool {
                None => h.update([0_u8]),
                Some(tool) => {
                    h.update([1_u8]);
                    hash_bytes(&mut h, tool.extension.as_str().as_bytes());
                    hash_bytes(&mut h, tool.name.as_str().as_bytes());
                }
            }
        }
    }
    Ok(PrefixDigest(h.finalize().into()))
}

fn hash_bytes(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_be_bytes());
    h.update(bytes);
}

/// Validates summary reduction bounds relative to the summarizable prefix.
///
/// # Errors
/// Returns [`CompactionError::SummaryTooLarge`] or
/// [`CompactionError::InsufficientReduction`] if configured bounds fail.
pub fn validate_reduction(
    config: &CompactionConfig,
    covered_bytes: usize,
    summary_bytes: usize,
) -> Result<(), CompactionError> {
    if summary_bytes > config.max_summary_bytes.get() {
        return Err(CompactionError::SummaryTooLarge);
    }
    if covered_bytes == 0 {
        return Err(CompactionError::InsufficientReduction);
    }
    let allowed = u128::from(covered_bytes as u64)
        .saturating_mul(u128::from(config.max_summary_ratio_bps))
        / 10_000;
    if u128::from(summary_bytes as u64) > allowed {
        return Err(CompactionError::InsufficientReduction);
    }
    Ok(())
}

/// Strips opaque provider continuity tokens from a cloned message (including
/// tokens nested inside `Part::ToolResult.parts`) using Norte's canonical
/// recursive helper (CACHE-R05).
pub fn strip_message_continuity(message: &mut Message) {
    *message = message.clone().without_continuity();
}
