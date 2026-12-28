//! Shared candidate preparation, policy preservation, and post-transition
//! budget projection used identically by boundary, background, and manual
//! compaction.

use crate::boundary::select_boundary;
use crate::budget::{estimate_messages_tokens, evaluate_budget};
use crate::candidate::{
    CompactionCandidate, compute_prefix_digest, strip_message_continuity, validate_reduction,
};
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
        conversation_binding_alias: Option<String>,
        cancellation: &CancellationToken,
    ) -> Result<CompactionCandidate, CompactionError> {
        if request
            .available_segment_records
            .is_some_and(|avail| avail < 2)
        {
            return Err(CompactionError::BudgetExceeded(
                "insufficient segment record headroom".into(),
            ));
        }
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
        let summarizable: Vec<&Message> = prefix
            .iter()
            .filter(|m| !matches!(m.role, Role::System | Role::Developer))
            .collect();
        let covered_bytes = north_domain::encoded_len(&summarizable)
            .map_err(|_| CompactionError::InvalidSummary("encode prefix".into()))?;
        let binding = resolve_binding(&self.models, &self.config, Some(&request.binding))?;
        let summary = match summarize_prefix(
            &self.inference,
            &binding,
            &self.config,
            prefix,
            cancellation,
        )
        .await
        {
            Ok(out) => {
                self.observer.record_usage(&out.usage);
                out
            }
            Err(failure) => {
                if let Some(usage) = failure.usage {
                    self.observer.record_usage(&usage);
                    self.record_unaccounted_usage(request.conversation, &usage);
                }
                if !matches!(
                    failure.error,
                    CompactionError::Cancelled | CompactionError::ShuttingDown
                ) {
                    self.observer.record(CompactionEvent::CompactionFailed {
                        conversation: request.conversation,
                        reason: error_label(&failure.error),
                    });
                }
                return Err(failure.error);
            }
        };
        if let Err(err) = validate_reduction(&self.config, covered_bytes, summary.text.len()) {
            self.record_unaccounted_usage(request.conversation, &summary.usage);
            self.observer.record(CompactionEvent::CompactionFailed {
                conversation: request.conversation,
                reason: error_label(&err),
            });
            return Err(err);
        }

        let mut replacement = Vec::with_capacity(boundary.policy_indices.len().saturating_add(1));
        let mut retained_bytes = 0_usize;
        for idx in &boundary.policy_indices {
            if let (Some(id), Some(msg), Some(prov)) = (
                request.item_ids.get(*idx),
                request.messages.get(*idx),
                request.provenances.get(*idx),
            ) && matches!(msg.role, Role::System | Role::Developer)
            {
                let mut clean = msg.clone();
                strip_message_continuity(&mut clean);
                let msg_bytes = north_domain::encoded_len(&clean).unwrap_or(256);
                retained_bytes = retained_bytes.saturating_add(msg_bytes);
                replacement.push(NewMessage {
                    id: *id,
                    message: clean,
                    provenance: prov.clone(),
                    evidence: MessageEvidence::default(),
                });
            }
        }
        let summary_bytes = summary.text.len();
        retained_bytes = retained_bytes
            .saturating_add(summary_bytes)
            .saturating_add(512);
        replacement.push(NewMessage {
            id: ItemId::generate(),
            message: Message::user(summary.text),
            provenance: MessageProvenance::Extension {
                extension: self.origin.clone(),
                visibility: north_conversations::ExtensionVisibility::Internal,
            },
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
        let post_tokens = estimate_messages_tokens(
            &self.config,
            request.instructions_bytes,
            request.tools_bytes,
            &projected,
        );
        let pre_est = estimate_messages_tokens(
            &self.config,
            request.instructions_bytes,
            request.tools_bytes,
            &request.messages,
        );
        let fails_ceiling = budget.effective_input_budget.is_some_and(|cap| {
            post_tokens > cap && budget.utilization_bps.is_some_and(|b| b >= 10_000)
        });
        if (post_tokens >= pre_est && post_tokens >= budget.current_input_tokens) || fails_ceiling {
            self.record_unaccounted_usage(request.conversation, &summary.usage);
            let err = if fails_ceiling {
                CompactionError::BudgetExceeded(
                    "post-compaction prompt still exceeds effective input budget".into(),
                )
            } else {
                CompactionError::InsufficientReduction
            };
            self.observer.record(CompactionEvent::CompactionFailed {
                conversation: request.conversation,
                reason: error_label(&err),
            });
            return Err(err);
        }
        budget.post_transition_input_tokens = Some(post_tokens);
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
            conversation_binding_alias,
            strategy,
            replacement,
            retained_bytes,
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
