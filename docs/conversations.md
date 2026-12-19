# Conversations: independent conversation storage

Conversations owns persisted conversational content. It does not execute
agents or inferences, choose models, manage tool grants, or own execution
lifecycle. Those remain with the agent behavior, North supervision, and the
Norte SDK respectively (see [architecture](../ARCHITECTURE.md)).

Two crates implement this capability:

- `north-conversations` — the canonical contract: identities, metadata,
  records, commits, reads, mutations, writer waiting, and typed errors. It
  has no Serde, filesystem, runtime, RAEP, or ICR dependency.
- `north-conversations-jsonl` — a transactional JSONL backend implementing
  `ConversationStore`. It is the only crate that serializes records.

Consumers depend on the trait and select the backend in trusted composition:

```rust
use north_conversations::{ConversationStore, CreateConversation, Wait};
use north_conversations_jsonl::{read_config, JsonlStore};
use std::time::Duration;

// Explicit directory from composition; no environment lookup occurs inside.
let plugin_directory = std::path::Path::new("/var/lib/harness/conversations-plugin");
let config = read_config(plugin_directory)?.storage;
let store = JsonlStore::open(plugin_directory, config)?;

let receipt = store.create(
    CreateConversation {
        id: north_conversations::ConversationId::generate(),
        operation_id: north_conversations::OperationId::generate(),
        name: north_conversations::ConversationName::new("planning")?,
        messages: Vec::new(),
    },
    &Wait::new(Duration::from_secs(10)),
)?;
let _ = receipt;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Identities and revisions

`ConversationId`, `SegmentId`, `ItemId`, and `OperationId` are independent
validated UUIDv7 newtypes. `SegmentId::root(conversation)` is the only
conversion between them and denotes the root segment. `Revision` versions
the whole conversation, `ContentRevision` versions the operative history
(rename does not change it), and `Sequence` is a segment-local record
position starting at zero. Conversation names are validated UTF-8 of
1–256 bytes without control characters or all-whitespace content, and are
never used as path components.

## Layout

```text
<plugin>/
├── config.toml
├── data/<conversation-id>/<segment-id>.jsonl
├── locks/<conversation-id>.writer.lock
├── locks/<conversation-id>.commit.lock
├── staging/
└── retired/<conversation-id>.retired
```

`config.toml` selects the backend (only `jsonl`) and bounds
(`max_record_bytes`, `max_transaction_bytes`, `max_segment_records`).
`initialize_config` creates defaults only when absent; `read_config`
rejects invalid files rather than inventing fallbacks.

## JSONL format v1

One UTF-8 JSON object per line, LF-terminated, no pretty printing:

```json
{"id":"<uuid>","sequence":0,"type":"metadata","data":{...}}
{"id":"<uuid>","sequence":1,"type":"message","data":{...native Message...}}
{"id":"<uuid>","sequence":2,"type":"commit","data":{...}}
```

`type` is the adjacently tagged `ConversationItem` variant
(`metadata` | `message` | `commit`). Message payloads are the complete
native `norte_core::Message` values — every part, origin, usage, and cache
class is preserved exactly. Metadata and commit DTOs use canonical scalar
spellings (lowercase hyphenated UUIDs, RFC 3339 UTC timestamps, lowercase
hex digests, typed enums). Decoding re-encodes the record and compares
bytes exactly, so unknown fields and non-canonical spellings are
corruption rather than input.

## Commits, digests, and idempotency

A logical modification is a group of records followed by one `Commit`
record. It becomes visible only when the commit validates and the file is
synchronized. `record_count` excludes the commit record itself.
`kind` is one of `Create`, `Append`, `Rename`, `Transition`, or `Seed`.
Seed and Transition are one logical modification spanning two files.

Commit digest (SHA-256, domain `north-conversations/commit/v1`): update
with the domain string, then length-frame (`u64` little-endian length
prefix) each of: conversation UUID bytes, segment UUID bytes, commit
record UUID bytes, commit sequence (`u64` LE framed), operation UUID
bytes, previous/revision/content revisions (`u64` LE framed each),
committed-at RFC 3339 bytes, record count (`u64` LE framed), canonical
kind JSON bytes, request-digest hex bytes, and finally each transaction
record's exact line bytes including LF, framed in order.

Request digest (SHA-256, domain `north-conversations/request/v1`): framed
modification kind tag, operation UUID, target conversation/segment/successor
UUIDs, expected content revision where applicable, name or message-ref and
boundary bytes where applicable, and for each supplied message its item
UUID plus its canonical `serde_json` bytes. Timestamps and physical
sequences are excluded, so a retry after a crash recomputes the same digest.

Transition `seed_digest` is the plain SHA-256 of the complete initial
prefix bytes of the successor file, including its seed commit line.

Idempotency is checked, under lock and after state reconstruction, against
every published commit of the conversation chain before preconditions of a
new modification: same operation and request digest returns the original
receipt; same operation with different content is `OperationConflict`.

## Writer and commit locks

Two distinct OS file locks per conversation (stable files in `locks/`,
never deleted): the logical *writer* serializes history composition
across inference/tool work, and the *commit* lock serializes physical
publication. Rename takes only the commit lock. Fork takes commit locks of
source and destination in `ConversationId` order and no writer. Locks are
held through `flock` on per-acquisition descriptors; process death
releases them. `Wait { timeout, cancellation }` bounds acquisition with a
monotonic deadline and distinguishes `TimedOut` from `Cancelled`.

All store operations are synchronous and blocking by design; async
consumers must run them as owned blocking work and collect completion.
There is no internal executor and no detached task.

## Segments, snapshots, fork, revert, delete

The active segment is found only by walking committed `next` links from
the root segment. A snapshot pins one segment position (`through` +
commit digest); reads through it never observe later commits, and paginate
without duplication or omission. Segments are never concatenated during
reads: after a transition, the successor is the operative history.

Fork copies a message prefix (per `MessageBoundary`) into a new root
segment with fresh item identities and `SegmentOrigin::Fork` provenance;
it works after the source is deleted. Revert publishes such a prefix as a
successor segment inside the same conversation (`SegmentOrigin::Revert`),
leaving all earlier segments untouched. Delete records a durable retired
marker, renames the folder into staging, and removes it; the identity can
never be recreated, and interrupted deletions complete on next open.
Corrupt conversations can still be deleted by identity.

## Recovery and corruption

Scanning is incremental and bounded per line. A group is visible only
with a valid commit. After the last valid commit, a tail of complete
valid records without a commit, or one incomplete final line without LF,
is recoverable: reads ignore it and the next commit truncates exactly
that tail under lock. Everything else — malformed complete lines, digest
mismatches, sequence gaps, duplicate identities, broken links, unknown
versions — is typed `Corrupt` (or `UnsupportedFormat`): bytes are
preserved, never repaired, and one corrupt conversation lists as
`Unavailable` while the others keep working.

## Security and limits

Linux local filesystems only; no NFS/SMB or power-loss guarantees beyond
the OS/filesystem/device are promised. New directories are `0700`, files
`0600`; segment files are opened only after plain-file (non-symlink,
non-special) validation, traversal is impossible because only validated
UUIDs become path components, and removal never follows symlinks. The
backend assumes the plugin directory is operator-owned; it does not
defend against another untrusted process rewriting that directory outside
the contract.

Record, transaction, and segment bounds are configured limits, never
truncation rules: oversized messages fail before commit. Reads are
paginated and additionally bounded by the transaction byte limit per
page. Scanning a segment is linear in its size; idempotency search walks
the published chain. No O(1) claim is made.

## What this backend does not guarantee

No media availability (references are preserved verbatim), no protection
against an attacker who can rewrite files and recompute digests, no
detection of a full rollback to a consistent older snapshot without an
external authority, no session/agent configuration, and no repair of
interrupted tool calls: a pending `ToolCall` without its result is valid
history that only a consumer may complete.
