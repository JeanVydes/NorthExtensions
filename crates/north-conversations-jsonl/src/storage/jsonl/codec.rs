//! The only JSONL serialization boundary of the backend.
//!
//! Encoding goes from concrete DTOs; decoding goes into concrete DTOs and
//! then through domain validation. A decoded record is re-encoded and the
//! bytes compared, so silently dropped unknown fields and non-canonical
//! scalar spellings are corruption, never accepted input.

pub(crate) mod commit;
pub(crate) mod metadata;
pub(crate) mod record;

use crate::model::{Commit, ConversationRecord};
use norte_core::Digest;
use north_conversations::{ConversationId, ItemId, SegmentId, Sequence};
use record::RecordWire;
use sha2::{Digest as _, Sha256};
use std::str::FromStr;

/// Why a physical line cannot become a domain record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodecError {
    /// The line is not a well-formed version-2 record.
    InvalidRecord,
    /// The metadata payload is invalid.
    InvalidMetadata,
    /// The commit payload is invalid.
    InvalidCommit,
    /// The line decodes but is not the canonical encoding of the record.
    NonCanonical,
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Frames one byte string into a hasher with an 8-byte little-endian length.
pub(crate) fn frame(hasher: &mut Sha256, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_le_bytes());
    hasher.update(bytes);
}

/// Frames a counter as eight little-endian bytes.
pub(crate) fn frame_u64(hasher: &mut Sha256, value: u64) {
    frame(hasher, &value.to_le_bytes());
}

/// Turns a finished hasher into the native `Digest` via its hex spelling.
///
/// # Errors
///
/// Returns a backend error if the hexadecimal spelling cannot be parsed
/// back, which would indicate an internal representation failure.
pub(crate) fn digest_of(hasher: Sha256) -> Result<Digest, north_conversations::StoreError> {
    let bytes = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            if let Some(digit) = HEX.get(usize::from(nibble)) {
                hex.push(char::from(*digit));
            }
        }
    }
    Digest::from_str(&hex).map_err(|error| {
        north_conversations::StoreError::Backend(north_conversations::BackendFailure {
            operation: north_conversations::StorageOperation::Write,
            source: Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                error.to_string(),
            )),
        })
    })
}

/// Canonical bytes of a commit kind, for digest framing.
pub(crate) fn kind_bytes(
    kind: &crate::model::CommitKind,
) -> Result<Vec<u8>, north_conversations::StoreError> {
    serde_json::to_vec(&commit::KindWire::from_kind(kind)).map_err(|error| {
        north_conversations::StoreError::Backend(north_conversations::BackendFailure {
            operation: north_conversations::StorageOperation::Write,
            source: Box::new(error),
        })
    })
}

/// Header hasher for a commit digest: domain separation plus framed fields.
///
/// The commit's own `digest` field is not covered, by construction.
#[allow(
    clippy::too_many_arguments,
    reason = "digest framing needs every header field explicitly"
)]
pub(crate) fn commit_hasher(
    conversation: ConversationId,
    segment: SegmentId,
    commit_id: ItemId,
    commit_sequence: Sequence,
    commit: &Commit,
) -> Result<Sha256, north_conversations::StoreError> {
    let mut hasher = Sha256::new();
    hasher.update(b"north-conversations/commit/v2");
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame(&mut hasher, segment.as_uuid().as_bytes());
    frame(&mut hasher, commit_id.as_uuid().as_bytes());
    frame_u64(&mut hasher, commit_sequence.get());
    frame(&mut hasher, commit.operation_id.as_uuid().as_bytes());
    frame_u64(&mut hasher, commit.previous_revision.get());
    frame_u64(&mut hasher, commit.revision.get());
    frame_u64(&mut hasher, commit.content_revision.get());
    frame(&mut hasher, commit.committed_at.to_string().as_bytes());
    frame_u64(&mut hasher, commit.record_count.get());
    frame(&mut hasher, &kind_bytes(&commit.kind)?);
    frame(&mut hasher, commit.request_digest.to_string().as_bytes());
    Ok(hasher)
}

/// Frames one committed record line into a commit hasher.
pub(crate) fn frame_commit_line(hasher: &mut Sha256, line: &[u8]) {
    frame(hasher, line);
}

/// Digest committing the transaction records and the commit header.
///
/// Domain-separated and length-framed; see `docs/conversations.md`.
#[allow(
    clippy::too_many_arguments,
    reason = "digest framing needs every header field explicitly"
)]
pub(crate) fn commit_digest(
    conversation: ConversationId,
    segment: SegmentId,
    commit_id: ItemId,
    commit_sequence: Sequence,
    commit: &Commit,
    group_lines: &[Vec<u8>],
) -> Result<Digest, north_conversations::StoreError> {
    let mut hasher = commit_hasher(conversation, segment, commit_id, commit_sequence, commit)?;
    for line in group_lines {
        frame_commit_line(&mut hasher, line);
    }
    digest_of(hasher)
}

/// Encodes one record as one LF-terminated JSONL line.
pub(crate) fn encode_record(record: &ConversationRecord) -> Result<Vec<u8>, CodecError> {
    let wire = RecordWire::from_record(record);
    let mut bytes = serde_json::to_vec(&wire).map_err(|_| CodecError::InvalidRecord)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Decodes one line without its trailing LF into a validated record.
///
/// The caller guarantees the line length bound; this function additionally
/// proves canonical form by exact re-encoding (accepting legacy v2 extension
/// provenance records lacking `visibility` as fail-closed `Internal`).
pub(crate) fn decode_line(line: &[u8]) -> Result<ConversationRecord, CodecError> {
    let wire: RecordWire = serde_json::from_slice(line).map_err(|_| CodecError::InvalidRecord)?;
    let has_legacy_ext = matches!(
        &wire.item,
        record::ItemWire::Message(msg)
            if matches!(msg.provenance, record::ProvenanceWire::Extension { visibility: None, .. })
    );
    let record = ConversationRecord::try_from(wire)?;
    let mut canonical = if has_legacy_ext {
        let mut bytes = serde_json::to_vec(&RecordWire::from_record_legacy(&record))
            .map_err(|_| CodecError::InvalidRecord)?;
        bytes.push(b'\n');
        bytes
    } else {
        encode_record(&record)?
    };
    canonical.pop();
    if canonical != line {
        return Err(CodecError::NonCanonical);
    }
    Ok(record)
}
