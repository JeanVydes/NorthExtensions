//! Incremental construction of one new segment file.

use super::encode_checked;
use crate::storage::jsonl::codec::{commit_hasher, digest_of, frame_commit_line};
use crate::storage::jsonl::filesystem::{backend, write_and_sync};
use norte_core::Digest;
use north_conversations::{Commit, ItemId, ResourceLimit, StoreError};
use sha2::{Digest as _, Sha256};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Incremental builder of one new segment file.
///
/// Records are written as they arrive (bounded memory); the commit digest
/// is completed by a streaming re-read of the prepared lines, and the seed
/// digest is the plain SHA-256 of the complete initial prefix.
pub struct SegmentBuilder {
    path: PathBuf,
    file: File,
    conversation: north_conversations::ConversationId,
    segment: north_conversations::SegmentId,
    max_record_bytes: usize,
    max_transaction_bytes: usize,
    max_segment_records: u64,
    bytes_written: usize,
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
        max_transaction_bytes: usize,
        max_segment_records: u64,
    ) -> Self {
        Self {
            path: path.to_path_buf(),
            file,
            conversation,
            segment,
            max_record_bytes,
            max_transaction_bytes,
            max_segment_records,
            bytes_written: 0,
            next_sequence: north_conversations::Sequence::ZERO,
            prefix_hasher: Sha256::new(),
        }
    }

    /// Next sequence to assign to a pushed record.
    #[must_use]
    pub fn next_sequence(&self) -> north_conversations::Sequence {
        self.next_sequence
    }

    /// Encodes and writes one record without synchronizing yet.
    pub fn push(
        &mut self,
        record: &north_conversations::ConversationRecord,
    ) -> Result<(), StoreError> {
        // Uniform capacity: this record, the coming commit record, and the
        // two records a future transition needs must all fit the segment.
        let prospective = self
            .next_sequence
            .get()
            .checked_add(4)
            .ok_or(StoreError::Overflow)?;
        if prospective > self.max_segment_records {
            return Err(StoreError::LimitExceeded(ResourceLimit::SegmentRecords));
        }
        let bytes = encode_checked(record, self.max_record_bytes)?;
        // Incremental transaction bound: the accumulated encoded size is
        // checked before this record is written into staging. The final
        // complete check (including the commit record) still runs in
        // `finish`, so no partial transaction is ever published.
        let accumulated = self
            .bytes_written
            .checked_add(bytes.len())
            .ok_or(StoreError::Overflow)?;
        if accumulated > self.max_transaction_bytes {
            return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
        }
        self.bytes_written = accumulated;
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
        // Stream the prepared lines once, framing each into the commit
        // hasher without retaining them.
        let digest = {
            let mut hasher = commit_hasher(
                self.conversation,
                self.segment,
                commit_id,
                sequence,
                &commit,
            )?;
            let read_file = crate::storage::jsonl::filesystem::open_read(&self.path)?;
            let mut reader = BufReader::with_capacity(8192, read_file);
            let mut current: Vec<u8> = Vec::new();
            let mut seen: u64 = 0;
            loop {
                current.clear();
                let consumed = reader
                    .read_until(b'\n', &mut current)
                    .map_err(|error| backend(north_conversations::StorageOperation::Read, error))?;
                if consumed == 0 {
                    break;
                }
                frame_commit_line(&mut hasher, &current);
                seen = seen.checked_add(1).ok_or(StoreError::Overflow)?;
            }
            if seen != record_count.get() {
                return Err(backend(
                    north_conversations::StorageOperation::Read,
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "prepared record count mismatch",
                    ),
                ));
            }
            digest_of(hasher)?
        };
        commit.digest = digest;
        let commit_record = north_conversations::ConversationRecord {
            id: commit_id,
            sequence,
            data: north_conversations::ConversationItem::Commit(commit.clone()),
        };
        let bytes = encode_checked(&commit_record, self.max_record_bytes)?;
        let transaction_total = self
            .bytes_written
            .checked_add(bytes.len())
            .ok_or(StoreError::Overflow)?;
        if transaction_total > self.max_transaction_bytes {
            return Err(StoreError::LimitExceeded(ResourceLimit::TransactionBytes));
        }
        self.prefix_hasher.update(&bytes);
        write_and_sync(&mut self.file, &bytes)?;
        let prefix_digest = digest_of(self.prefix_hasher.clone())?;
        Ok((commit, prefix_digest))
    }
}
