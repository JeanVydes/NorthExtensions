//! Shared candidate preparation, policy preservation, and post-transition
//! budget projection used identically by boundary, background, and manual
//! compaction.

use crate::boundary::select_boundary;
use crate::budget::{estimate_messages_tokens, evaluate_budget};
use crate::candidate::{CompactionCandidate, compute_prefix_digest, validate_reduction};
use crate::engine::CompactionEngine;
use crate::error::CompactionError;
use crate::infer::{resolve_binding, summarize_prefix};
use crate::observe::CompactionEvent;
use norte_core::{Message, Role};
use north_agent_loop::{ContextPrepareRequest, ContextStrategyKind};
use north_conversations::{
    ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, SegmentId,
};
use tokio_util::sync::CancellationToken;

impl CompactionEngine {
    #[allow(
        clippy::too_many_lines,
        reason = "prepares boundary, digest, supervised summary, policy carry-over, and budget projection"
    )]
    pub(crate) async fn prepare_candidate(
        &self,
        request: &ContextPrepareRequest,
        strategy: ContextStrategyKind,
        cancellation: &CancellationToken,
    ) -> Result<CompactionCandidate, CompactionError> {
        let boundary = select_boundary(&request.messages, self.config.keep_recent_messages)
            .ok_or(CompactionError::NoSafeBoundary)?;
        let prefix = request
            .messages
            .get(..boundary.covered_prefix_len)
            .ok_or(CompactionError::NoSafeBoundary)?;
        let digest = compute_prefix_digest(
            request.conversation,
            request.segment_id,
            boundary.covered_prefix_len,
            &request.item_ids,
            &request.messages,
            &request.provenances,
            &request.evidence,
        )?;
        let covered_bytes = serde_json::to_vec(prefix)
            .map_err(|err| CompactionError::InvalidSummary(err.to_string()))?
            .len();
        let binding = resolve_binding(&self.models, &self.config, Some(&request.binding))?;
        let summary = summarize_prefix(
            &self.inference,
            &binding,
            &self.config,
            prefix,
            cancellation,
        )
        .await
        .inspect_err(|err| {
            self.observer.record(CompactionEvent::CompactionFailed {
                conversation: request.conversation,
                reason: error_label(err),
            });
        })?;
        validate_reduction(&self.config, covered_bytes, summary.text.len())?;

        let mut replacement = Vec::with_capacity(boundary.policy_indices.len().saturating_add(1));
        for idx in &boundary.policy_indices {
            if let (Some(id), Some(msg), Some(prov), Some(ev)) = (
                request.item_ids.get(*idx),
                request.messages.get(*idx),
                request.provenances.get(*idx),
                request.evidence.get(*idx),
            ) && matches!(msg.role, Role::System | Role::Developer)
            {
                replacement.push(NewMessage {
                    id: *id,
                    message: msg.clone(),
                    provenance: prov.clone(),
                    evidence: ev.clone(),
                });
            }
        }
        let summary_bytes = summary.text.len();
        replacement.push(NewMessage {
            id: ItemId::generate(),
            message: Message::user(summary.text),
            provenance: MessageProvenance::Extension(self.origin.clone()),
            evidence: MessageEvidence::default(),
        });
        let successor = SegmentId::generate();
        let mut budget = evaluate_budget(&self.config, request);
        let projected: Vec<Message> = replacement
            .iter()
            .map(|m| m.message.clone())
            .chain(
                request
                    .messages
                    .get(boundary.covered_prefix_len..)
                    .unwrap_or(&[])
                    .iter()
                    .cloned(),
            )
            .collect();
        budget.post_transition_input_tokens = Some(estimate_messages_tokens(
            &self.config,
            request.instructions_bytes,
            request.tools_bytes,
            &projected,
        ));
        self.observer.record(CompactionEvent::CandidateReady {
            conversation: request.conversation,
            successor,
            duration_ms: summary.duration_ms,
            usage: summary.usage.clone(),
        });
        Ok(CompactionCandidate {
            operation_id: OperationId::generate(),
            conversation: request.conversation,
            segment_id: request.segment_id,
            observed_revision: request.content_revision,
            successor,
            covered_prefix_len: boundary.covered_prefix_len,
            prefix_digest: digest,
            policy_digest: self.config.policy_digest,
            binding_alias: request.binding.alias.as_str().to_owned(),
            strategy,
            replacement,
            retained_bytes: summary_bytes.saturating_add(512),
            compaction_usage: Some(summary.usage),
            budget,
        })
    }
}

fn error_label(err: &CompactionError) -> &'static str {
    match err {
        CompactionError::TimedOut => "timeout",
        CompactionError::Cancelled => "cancelled",
        CompactionError::EmptySummary => "empty_summary",
        CompactionError::SummaryTooLarge => "summary_too_large",
        CompactionError::InsufficientReduction => "insufficient_reduction",
        CompactionError::ModelUnavailable(_) => "model_unavailable",
        CompactionError::BudgetExceeded(_) => "budget_exceeded",
        CompactionError::Inference(_) => "inference_error",
        CompactionError::Storage(_) => "storage_error",
        _ => "failed",
    }
}
