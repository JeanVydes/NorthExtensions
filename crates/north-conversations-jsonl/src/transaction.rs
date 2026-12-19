//! Transaction primitives shared by every mutation: request digests,
//! segment building, and durable group publication.

pub(crate) mod append;
pub(crate) mod transition;

use crate::codec::{commit_digest, digest_of, encode_record, frame, frame_u64};
use crate::filesystem::{backend, write_and_sync};
use norte_core::Digest;
use north_conversations::{Commit, InvalidInput, ItemId, NewMessage, ResourceLimit, StoreError};
use sha2::{Digest as _, Sha256};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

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
    let bytes = encode_record(record)
        .map_err(|_| StoreError::InvalidInput(InvalidInput::InvalidRevision))?;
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

fn frame_message(hasher: &mut Sha256, id: ItemId, message: &norte_core::Message) {
    frame(hasher, id.as_uuid().as_bytes());
    let bytes = serde_json::to_vec(message).unwrap_or_default();
    frame(hasher, &bytes);
}

fn request_hasher(tag: &[u8]) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"north-conversations/request/v1");
    frame(&mut hasher, tag);
    hasher
}

/// Request digest of a create modification.
pub(crate) fn digest_create(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    name: &north_conversations::ConversationName,
    messages: &[NewMessage],
) -> Digest {
    let mut hasher = request_hasher(b"create");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame(&mut hasher, name.as_str().as_bytes());
    for message in messages {
        frame_message(&mut hasher, message.id, &message.message);
    }
    digest_of(hasher)
}

/// Request digest of an append modification.
pub(crate) fn digest_append(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    expected: north_conversations::ContentRevision,
    messages: &[NewMessage],
) -> Digest {
    let mut hasher = request_hasher(b"append");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame_u64(&mut hasher, expected.get());
    for message in messages {
        frame_message(&mut hasher, message.id, &message.message);
    }
    digest_of(hasher)
}

/// Request digest of a rename modification.
pub(crate) fn digest_rename(
    operation: north_conversations::OperationId,
    conversation: north_conversations::ConversationId,
    name: &north_conversations::ConversationName,
) -> Digest {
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
) -> Digest {
    let mut hasher = request_hasher(b"transition");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame(&mut hasher, conversation.as_uuid().as_bytes());
    frame_u64(&mut hasher, expected.get());
    frame(&mut hasher, successor.as_uuid().as_bytes());
    for message in messages {
        frame_message(&mut hasher, message.id, &message.message);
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
) -> Digest {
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
) -> Digest {
    let mut hasher = request_hasher(b"revert");
    frame(&mut hasher, operation.as_uuid().as_bytes());
    frame_u64(&mut hasher, expected.get());
    frame_ref(&mut hasher, source);
    frame_boundary(&mut hasher, boundary);
    frame(&mut hasher, successor.as_uuid().as_bytes());
    digest_of(hasher)
}

/// Incremental builder of one new segment file.
///
/// Records are written as they arrive (bounded memory); the commit digest
/// is completed by a streaming re-read of the prepared lines, and the seed
/// digest is the plain SHA-256 of the complete initial prefix.
pub(crate) struct SegmentBuilder {
    path: PathBuf,
    file: File,
    conversation: north_conversations::ConversationId,
    segment: north_conversations::SegmentId,
    max_record_bytes: usize,
    next_sequence: north_conversations::Sequence,
    prefix_hasher: Sha256,
}

impl SegmentBuilder {
    /// Starts building a fresh file that was just created exclusively.
    pub fn new(
        path: &Path,
        file: File,
        conversation: north_conversations::ConversationId,
        segment: north_conversations::SegmentId,
        max_record_bytes: usize,
    ) -> Self {
        Self {
            path: path.to_path_buf(),
            file,
            conversation,
            segment,
            max_record_bytes,
            next_sequence: north_conversations::Sequence::ZERO,
            prefix_hasher: Sha256::new(),
        }
    }

    /// Encodes and writes one record without synchronizing yet.
    pub fn push(
        &mut self,
        record: &north_conversations::ConversationRecord,
    ) -> Result<(), StoreError> {
        let bytes = encode_checked(record, self.max_record_bytes)?;
        self.file
            .write_all(&bytes)
            .map_err(|error| backend(north_conversations::StorageOperation::Write, error))?;
        self.prefix_hasher.update(&bytes);
        self.next_sequence = self.next_sequence.incremented()?;
        Ok(())
    }

    /// Appends the commit record, synchronizes, and returns the filled
    /// commit plus the digest of the complete file prefix.
    pub fn finish(
        mut self,
        mut commit: Commit,
        commit_id: ItemId,
    ) -> Result<(Commit, Digest), StoreError> {
        let record_count =
            std::num::NonZeroU64::new(self.next_sequence.get()).ok_or(StoreError::Overflow)?;
        commit.record_count = record_count;
        let sequence = self.next_sequence;
        // Stream the prepared lines once to frame the commit digest.
        let digest = {
            let read_file = crate::filesystem::open_read(&self.path)?;
            let mut reader = BufReader::with_capacity(8192, read_file);
            let mut lines: Vec<Vec<u8>> = Vec::new();
            let mut current: Vec<u8> = Vec::new();
            loop {
                let consumed = reader
                    .read_until(b'\n', &mut current)
                    .map_err(|error| backend(north_conversations::StorageOperation::Read, error))?;
                if consumed == 0 {
                    break;
                }
                lines.push(std::mem::take(&mut current));
            }
            commit_digest(
                self.conversation,
                self.segment,
                commit_id,
                sequence,
                &commit,
                &lines,
            )
        };
        commit.digest = digest;
        let commit_record = north_conversations::ConversationRecord {
            id: commit_id,
            sequence,
            data: north_conversations::ConversationItem::Commit(commit.clone()),
        };
        let bytes = encode_checked(&commit_record, self.max_record_bytes)?;
        self.prefix_hasher.update(&bytes);
        write_and_sync(&mut self.file, &bytes)?;
        let prefix_digest = digest_of(self.prefix_hasher.clone());
        Ok((commit, prefix_digest))
    }
}
