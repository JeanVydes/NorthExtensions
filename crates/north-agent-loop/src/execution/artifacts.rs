//! Ephemeral conversation-scoped `MediaSource::Blob` materialization for inference requests.
//!
//! Persisted JSONL history keeps compact content-addressed `MediaSource::Blob(id)` references;
//! immediately before invoking inference, verified payload bytes are loaded strictly from the
//! owning conversation's durable artifact store so multimodal turns survive daemon restarts
//! without cross-conversation leakage or silent drops.

use crate::LoopError;
use crate::persistence::Storage;
use norte_core::{MediaSource, Message, Part};
use north_conversations::{ConversationId, Wait};

fn parts_have_blob(parts: &[Part]) -> bool {
    parts.iter().any(|part| match part {
        Part::Media(media) => matches!(media.source, MediaSource::Blob(_)),
        Part::ToolResult(result) => parts_have_blob(&result.parts),
        _ => false,
    })
}

async fn resolve_parts(
    storage: &Storage,
    conversation: ConversationId,
    parts: &mut [Part],
    wait: &Wait,
) -> Result<(), LoopError> {
    for part in parts {
        match part {
            Part::Media(media) => {
                if let MediaSource::Blob(blob_id) = media.source {
                    let record = storage
                        .get_artifact(conversation, blob_id, wait.clone())
                        .await?
                        .ok_or(LoopError::InvalidHistory)?;
                    media.source = MediaSource::Inline(record.bytes);
                }
            }
            Part::ToolResult(result) => {
                Box::pin(resolve_parts(
                    storage,
                    conversation,
                    &mut result.parts,
                    wait,
                ))
                .await?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Returns `Ok(None)` when no message references a blob (zero allocations or I/O),
/// or `Ok(Some(resolved))` with every `MediaSource::Blob` replaced by verified inline bytes
/// loaded strictly from `conversation`.
pub(crate) async fn resolve_history_blobs(
    storage: &Storage,
    conversation: ConversationId,
    messages: &[Message],
    wait: &Wait,
) -> Result<Option<Vec<Message>>, LoopError> {
    if !messages.iter().any(|msg| parts_have_blob(&msg.parts)) {
        return Ok(None);
    }
    let mut resolved = messages.to_vec();
    for msg in &mut resolved {
        resolve_parts(storage, conversation, &mut msg.parts, wait).await?;
    }
    Ok(Some(resolved))
}
