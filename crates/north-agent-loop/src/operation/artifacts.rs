//! Pre-commit capability validation and durable session-to-conversation artifact persistence.

use crate::SubmitRequest;
use crate::service::LoopService;
use norte_core::{MediaKind, MediaPart, MediaSource, Modality, Part};
use north_conversations::{PutArtifact, StoreError, Wait};
use north_domain::ArtifactId;
use north_inference_api::ModelSelection;
use north_operation_api::{InvocationView, ResourceRef, RuntimeError};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

fn media_modality(kind: MediaKind) -> Option<Modality> {
    match kind {
        MediaKind::Image => Some(Modality::Image),
        MediaKind::Audio => Some(Modality::Audio),
        MediaKind::Video => Some(Modality::Video),
        MediaKind::Document => Some(Modality::Document),
        _ => None,
    }
}

fn collect_media(parts: &[Part], out: &mut Vec<MediaPart>) {
    for part in parts {
        match part {
            Part::Media(media) => out.push(media.clone()),
            Part::ToolResult(result) => collect_media(&result.parts, out),
            _ => {}
        }
    }
}

fn resolve_binding(
    service: &LoopService,
    req: &SubmitRequest,
) -> Result<north_inference_api::BindingDescriptor, RuntimeError> {
    let agents = &service.inner.services.agents;
    let definition = match req.agent.as_ref() {
        Some(id) => agents.get(id).ok_or(RuntimeError::NotFound)?,
        None => agents.default_agent().ok_or(RuntimeError::Failed {
            message: "no default agent configured".to_owned(),
            retryable: false,
        })?,
    };
    let models = service.inner.services.models.as_ref();
    let target: Option<&ModelSelection> = req.model_override.as_ref().or(definition.model.as_ref());
    match target {
        Some(sel) => models.resolve(sel).map_err(|err| RuntimeError::Failed {
            message: format!("model unavailable: {err}"),
            retryable: false,
        }),
        None => models.default_binding().ok_or(RuntimeError::Failed {
            message: "no default model binding configured".to_owned(),
            retryable: false,
        }),
    }
}

fn check_media_against_binding(
    binding: &north_inference_api::BindingDescriptor,
    media: &MediaPart,
    modality_count: usize,
    payload_bytes: Option<u64>,
) -> Result<(), RuntimeError> {
    let Some(modality) = media_modality(media.kind) else {
        return Err(RuntimeError::Failed {
            message: "unsupported media modality".to_owned(),
            retryable: false,
        });
    };
    let Some(limits) = binding.capabilities.modalities().input().get(&modality) else {
        return Err(RuntimeError::Failed {
            message: format!(
                "model '{}/{}' does not accept '{modality:?}' input attachments",
                binding.model.provider, binding.model.model
            ),
            retryable: false,
        });
    };
    if !limits.mime_types().is_empty() && !limits.mime_types().contains(&media.mime) {
        return Err(RuntimeError::Failed {
            message: format!(
                "model '{}/{}' does not accept MIME '{}' for '{modality:?}' input",
                binding.model.provider, binding.model.model, media.mime
            ),
            retryable: false,
        });
    }
    if let Some(max_count) = limits.max_count()
        && usize::try_from(max_count).is_ok_and(|max| modality_count > max)
    {
        return Err(RuntimeError::Failed {
            message: format!(
                "model '{}/{}' allows at most {max_count} '{modality:?}' attachments (got {modality_count})",
                binding.model.provider, binding.model.model
            ),
            retryable: false,
        });
    }
    if let (Some(max_bytes), Some(bytes)) = (limits.max_bytes(), payload_bytes)
        && bytes > max_bytes
    {
        return Err(RuntimeError::Failed {
            message: format!(
                "model '{}/{}' rejects '{modality:?}' attachment ({bytes} B exceeds max {max_bytes} B)",
                binding.model.provider, binding.model.model
            ),
            retryable: false,
        });
    }
    Ok(())
}

fn map_store_error(err: StoreError) -> RuntimeError {
    match err {
        StoreError::NotFound { .. } | StoreError::RetiredConversation { .. } => {
            RuntimeError::NotFound
        }
        other => RuntimeError::Failed {
            message: format!("failed to persist conversation artifact: {other}"),
            retryable: false,
        },
    }
}

/// Validates every media part against the resolved model binding and persists
/// session-authorized `MediaSource::Blob` bytes durably into `req.conversation`'s
/// artifact store before admission.
///
/// Cross-session, cross-principal, and cross-conversation blob references fail closed.
pub(super) async fn prepare_message_artifacts(
    service: &LoopService,
    invocation: &InvocationView,
    req: &SubmitRequest,
) -> Result<(), RuntimeError> {
    let mut media_parts = Vec::new();
    collect_media(&req.message.parts, &mut media_parts);
    if media_parts.is_empty() {
        return Ok(());
    }
    let binding = resolve_binding(service, req)?;
    let mut counts: BTreeMap<Modality, usize> = BTreeMap::new();
    for media in &media_parts {
        let Some(modality) = media_modality(media.kind) else {
            return Err(RuntimeError::Failed {
                message: "unsupported media modality".to_owned(),
                retryable: false,
            });
        };
        let count = counts.entry(modality).or_insert(0);
        *count = count.saturating_add(1);
        let inline_len = match &media.source {
            MediaSource::Inline(bytes) => Some(u64::try_from(bytes.len()).unwrap_or(u64::MAX)),
            _ => None,
        };
        check_media_against_binding(&binding, media, *count, inline_len)?;
    }

    let ResourceRef::Session(session_id) = invocation.resource() else {
        return Err(RuntimeError::NotFound);
    };
    let wait_timeout = service
        .inner
        .limits
        .writer_wait
        .min(Duration::from_secs(30));
    // Phase 1: resolve, verify SHA-256 digest, and check binding limits for ALL blobs
    // BEFORE persisting any artifact so a late failure never writes partial unreferenced blobs.
    let mut pending_puts: Vec<PutArtifact> = Vec::new();
    for media in &media_parts {
        let MediaSource::Blob(blob_id) = media.source else {
            continue;
        };
        let session_bytes = if let Some(access) = service.inner.services.artifact_access.as_ref() {
            access
                .read_session_artifact(invocation.principal(), session_id, ArtifactId::new(blob_id))
                .await?
        } else {
            None
        };
        if let Some(bytes) = session_bytes {
            if norte_core::BlobId::of(&bytes) != blob_id {
                return Err(RuntimeError::Failed {
                    message: "session artifact integrity check failed".to_owned(),
                    retryable: false,
                });
            }
            let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            check_media_against_binding(&binding, media, 1, Some(size))?;
            pending_puts.push(PutArtifact {
                conversation: req.conversation,
                kind: media.kind,
                mime: media.mime.clone(),
                name: None,
                bytes,
            });
            continue;
        }
        // Not authorized in this session: allow ONLY if already durably owned by this conversation.
        let store = Arc::clone(&service.inner.services.conversations);
        let conv = req.conversation;
        let wait = Wait::new(wait_timeout);
        let existing =
            tokio::task::spawn_blocking(move || store.artifact_meta(conv, blob_id, &wait))
                .await
                .map_err(|_| RuntimeError::OutcomeUnknown {
                    message: "artifact lookup task failed".to_owned(),
                })?
                .map_err(map_store_error)?;
        let Some(meta) = existing else {
            return Err(RuntimeError::Denied {
                reason: "artifact is not authorized for this session or conversation".to_owned(),
            });
        };
        check_media_against_binding(&binding, media, 1, Some(meta.bytes))?;
    }
    // Phase 2: persist all verified blobs only after the whole message passes validation.
    for put in pending_puts {
        let store = Arc::clone(&service.inner.services.conversations);
        let wait = Wait::new(wait_timeout);
        tokio::task::spawn_blocking(move || store.put_artifact(put, &wait))
            .await
            .map_err(|_| RuntimeError::OutcomeUnknown {
                message: "artifact persistence task failed".to_owned(),
            })?
            .map_err(map_store_error)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "artifacts_tests.rs"]
mod tests;
