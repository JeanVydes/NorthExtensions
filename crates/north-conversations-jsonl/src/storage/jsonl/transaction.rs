//! Transaction primitives shared by every mutation: request digests,
//! segment building, and durable group publication.

pub(crate) mod append;
pub(crate) mod build;
pub(crate) mod rename;
pub(crate) mod transition;

pub(crate) use build::SegmentBuilder;

use crate::storage::jsonl::codec::{digest_of, encode_record, frame, frame_u64};
use norte_core::Digest;
use north_conversations::{
    BackendFailure, ItemId, NewMessage, ResourceLimit, StorageOperation, StoreError,
};
use sha2::{Digest as _, Sha256};

/// Validates that new message identities are unique within the request.
pub(crate) fn validate_unique(messages: &[NewMessage]) -> Result<(), StoreError> {
    let mut seen = std::collections::HashSet::new();
    for message in messages {
        if !seen.insert(message.id) {
            return Err(StoreError::DuplicateItem { item: message.id });
        }
    }
    Ok(())
}

/// Encodes a record, enforcing the per-record bound.
pub(crate) fn encode_checked(
    record: &north_conversations::ConversationRecord,
    max_record_bytes: usize,
) -> Result<Vec<u8>, StoreError> {
    let bytes = encode_record(record).map_err(|_| {
        StoreError::Backend(BackendFailure {
            operation: StorageOperation::Write,
            source: Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "record encoding failed",
            )),
        })
    })?;
    if bytes.len() > max_record_bytes {
        return Err(StoreError::LimitExceeded(ResourceLimit::RecordBytes));
    }
    Ok(bytes)
}

/// Enforces the whole-transaction bound over prepared lines.
pub(crate) fn check_transaction(
    lines: &[Vec<u8>],
    max_transaction_bytes: usize,
) -> Result<(), StoreError> {
    let mut total = 0_usize;
    for line in lines {
        total = total.checked_add(line.len()).ok_or(StoreError::Overflow)?;
        if total > max_transaction_bytes {
            return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
        }
    }
    Ok(())
}

fn frame_message(
    hasher: &mut Sha256,
    id: ItemId,
    message: &norte_core::Message,
    provenance: &north_conversations::MessageProvenance,
    evidence: &north_conversations::MessageEvidence,
) -> Result<(), StoreError> {
    frame(hasher, id.as_uuid().as_bytes());
    let bytes = serde_json::to_vec(message).map_err(|error| {
        StoreError::Backend(BackendFailure {
            operation: StorageOperation::Write,
            source: Box::new(error),
        })
    })?;
    frame(hasher, &bytes);
    frame(hasher, b"north:message-provenance:v1");
    let provenance_bytes = serde_json::to_vec(
        &crate::storage::jsonl::codec::record::ProvenanceWire::from_provenance(provenance),
    )
    .map_err(|error| {
        StoreError::Backend(BackendFailure {
            operation: StorageOperation::Write,
            source: Box::new(error),
        })
    })?;
    frame(hasher, &provenance_bytes);
    if !evidence.is_empty() {
        frame(hasher, b"north:message-evidence:v1");
        let encoded = serde_json::to_vec(evidence).map_err(|error| {
            StoreError::Backend(BackendFailure {
                operation: StorageOperation::Write,
                source: Box::new(error),
            })
        })?;
        frame(hasher, &encoded);
    }
    Ok(())
}

fn request_hasher(tag: &[u8]) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"north-conversations/request/v2");
    frame(&mut hasher, tag);
    hasher
}

/// Request digest of a create modification.
pub(crate) fn digest_create(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    name: &north_conversations::ConversationName,
    messages: &[NewMessage],
) -> Result<Digest, StoreError> {
    let mut hasher = request_hasher(b"create");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame(&mut hasher, name.as_str().as_bytes());
    for message in messages {
        frame_message(
            &mut hasher,
            message.id,
            &message.message,
            &message.provenance,
            &message.evidence,
        )?;
    }
    digest_of(hasher)
}

/// Request digest of an append modification.
pub(crate) fn digest_append(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    expected: north_conversations::ContentRevision,
    messages: &[NewMessage],
) -> Result<Digest, StoreError> {
    let mut hasher = request_hasher(b"append");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame_u64(&mut hasher, expected.get());
    for message in messages {
        frame_message(
            &mut hasher,
            message.id,
            &message.message,
            &message.provenance,
            &message.evidence,
        )?;
    }
    digest_of(hasher)
}

/// Request digest of a rename modification.
pub(crate) fn digest_rename(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    name: &north_conversations::ConversationName,
) -> Result<Digest, StoreError> {
    let mut hasher = request_hasher(b"rename");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame(&mut hasher, name.as_str().as_bytes());
    digest_of(hasher)
}

/// Request digest of a transition modification.
pub(crate) fn digest_transition(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    expected: north_conversations::ContentRevision,
    successor: north_conversations::SegmentId,
    messages: &[NewMessage],
) -> Result<Digest, StoreError> {
    let mut hasher = request_hasher(b"transition");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame_u64(&mut hasher, expected.get());
    frame(&mut hasher, successor.as_uuid().as_bytes());
    for message in messages {
        frame_message(
            &mut hasher,
            message.id,
            &message.message,
            &message.provenance,
            &message.evidence,
        )?;
    }
    digest_of(hasher)
}

fn frame_ref(hasher: &mut Sha256, reference: &north_conversations::MessageRef) {
    frame(hasher, reference.conversation_id.as_uuid().as_bytes());
    frame(hasher, reference.segment_id.as_uuid().as_bytes());
    frame(hasher, reference.item_id.as_uuid().as_bytes());
}

fn frame_boundary(hasher: &mut Sha256, boundary: north_conversations::MessageBoundary) {
    let byte = match boundary {
        north_conversations::MessageBoundary::Through => 1_u8,
        north_conversations::MessageBoundary::Before => 2_u8,
    };
    frame(hasher, &[byte]);
}

/// Request digest of a fork modification.
pub(crate) fn digest_fork(
    operation: north_conversations::OperationId,
    source: &north_conversations::MessageRef,
    boundary: north_conversations::MessageBoundary,
    destination: north_conversations::ConversationId,
    name: &north_conversations::ConversationName,
) -> Result<Digest, StoreError> {
    let mut hasher = request_hasher(b"fork");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame_ref(&mut hasher, source);
    frame_boundary(&mut hasher, boundary);
    frame(&mut hasher, destination.as_uuid().as_bytes());
    frame(&mut hasher, name.as_str().as_bytes());
    digest_of(hasher)
}

/// Request digest of a revert modification.
pub(crate) fn digest_revert(
    operation: north_conversations::OperationId,
    expected: north_conversations::ContentRevision,
    source: &north_conversations::MessageRef,
    boundary: north_conversations::MessageBoundary,
    successor: north_conversations::SegmentId,
) -> Result<Digest, StoreError> {
    let mut hasher = request_hasher(b"revert");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame_u64(&mut hasher, expected.get());
    frame_ref(&mut hasher, source);
    frame_boundary(&mut hasher, boundary);
    frame(&mut hasher, successor.as_uuid().as_bytes());
    digest_of(hasher)
}
