# Conversations: independent conversation storage

Conversations owns persisted conversational content. It does not execute
agents or inferences, choose models, manage tool grants, or own execution
lifecycle. Those remain with the agent behavior, North supervision, and the
Norte SDK respectively (see [architecture](../ARCHITECTURE.md)).

The standard domain and its public contract are owned by North as
`north-conversations`. This repository supplies the optional native extension
and JSONL backend in `north-conversations-jsonl`: it implements the standard
`ConversationStore` through North's backend-independent `StoreAdapter` and
registers the standard domain operations. Consumers depend only on the North
contract; the backend is replaceable.

Consumers declare the service requirement in their manifest:

```toml
[requires."north.conversations.store"]
version = "0.2.0"
cardinality = "exactly-one"
```

and receive the typed service from the native extension context:

```rust
use north_conversations::{ConversationsContract, CreateConversation, Wait};
use std::time::Duration;

let conversations = context.require::<ConversationsContract>()?;
let receipt = conversations.create(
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

Consumers never open the backend, read its configuration or decide its
filesystem location. The JSONL backend remains available for explicit
standalone use as `north_conversations_jsonl::storage::jsonl::JsonlStore`.

An asynchronous consumer runs these blocking operations as owned blocking
work and waits for completion; cancelling the caller is not proof that an
already-started commit was cancelled:

```rust,ignore
let store = conversations.clone();
let result = tokio::task::spawn_blocking(move || store.head(id, &wait)).await??;
```

## Installation as a native extension

Declare the package in the North configuration with an exact Git revision:

```toml
[extensions.conversations]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "EXACT_40_CHARACTER_COMMIT"
package = "north-conversations-jsonl"
disabled = false
```

Then synchronize and start:

```bash
northd extensions sync --config north.toml --north-rev "$NORTH_REV"
northd extensions list --config north.toml
northd extensions graph --config north.toml
northd --config north.toml
```

The canonical extension identity `north.conversations` owns the persistent
root `north.toml.extensions/plugins/north.conversations/`; the local alias is
only configuration. Renaming the alias, disabling or re-enabling the extension
never discards `config.toml`, `data/`, `locks/`, `staging/` or `retired/`.
Plugin-local configuration is the `[storage]` table described below; North
never parses it. Installation executes trusted native Rust code in the daemon
process: this is not a sandbox.

## Writer ownership

`ConversationWriter` is opaque, non-clonable and backend-independent. It
represents actually acquired logical ownership; the service adapter validates
that a handle belongs to the issuing instance and rejects foreign handles with
`InvalidWriter` before touching history. Releasing or deleting consumes the
writer. Explicit release returns the backend result; the adapter also invokes
the backend release path from `Drop` as a safety net so no path can retain the
writer indefinitely. A secondary release failure is diagnosed without
replacing a committed receipt or a primary operation error.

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

## Application provenance and trust boundary

Every `NewMessage` requires a `MessageProvenance` (`User`, `Model`, or
`Extension(ExtensionId)`), persisted atomically alongside the native
`norte_core::Message` and optional `MessageEvidence`.

- **Distinct from native `Role`**: a native `Role::User` message may carry
  `MessageProvenance::Extension(_)` (for example, future external inputs).
  Conversations never alters `Role` or injects textual origin labels into
  model requests.
- **Distinct from native `MessageOrigin`**: `MessageOrigin` records provider
  generation metadata inside the native `Message`; `MessageProvenance` records
  application-level semantic origin.
- **Distinct from writer identity**: the extension holding `ConversationWriter`
  (for example `north.agent-loop`) may commit `User`, `Model`, or `Extension`
  messages on behalf of their semantic producers.
- **Distinct from evidence**: `MessageEvidence` continues to store
  `ContinuityProof` and `ToolDisclosures` (authentic `ToolId` + `CallId`)
  independently of `MessageProvenance`.
- **Trust boundary**: `ConversationStore` records the provenance supplied
  through an authorized writer handle. It does not independently authenticate
  human authorship, model generation, or extension origin. A stored
  `ExtensionId` is semantic metadata, not an authorization grant. Future
  external-input admission must derive extension provenance from authentic host
  origin before constructing a `NewMessage`.

## JSONL format v2

One UTF-8 JSON object per line, LF-terminated, no pretty printing:

```json
{"id":"<uuid>","sequence":0,"type":"metadata","data":{...}}
{"id":"<uuid>","sequence":1,"type":"message","data":{"message":{...native Message...},"provenance":{"kind":"user"}}}
{"id":"<uuid>","sequence":2,"type":"commit","data":{...}}
```

`type` is the adjacently tagged `ConversationItem` variant
(`metadata` | `message` | `commit`). Every `message` payload wraps the
complete native `norte_core::Message`, mandatory tagged `provenance`
(`{"kind":"user"}` | `{"kind":"model"}` | `{"kind":"extension","id":"<extension-id>"}`),
and optional non-empty `evidence`. Empty `evidence` objects are rejected as
non-canonical.

Pre-provenance format v1 conversations (`schema_version = 1`) are explicitly
rejected with `StoreError::UnsupportedFormat { version: 1 }`. Existing bytes
are preserved untouched and never deleted, rewritten, or silently treated as
`User`.

Metadata and commit DTOs use canonical scalar spellings (lowercase hyphenated
UUIDs, RFC 3339 UTC timestamps, lowercase hex digests, typed enums). Decoding
re-encodes the record and compares bytes exactly, so unknown fields and
non-canonical spellings are corruption rather than input.

## Commits, digests, and idempotency

A logical modification is a group of records followed by one `Commit`
record. It becomes visible only when the commit validates and the file is
synchronized. `record_count` excludes the commit record itself.
`kind` is one of `Create`, `Append`, `Rename`, `Transition`, or `Seed`.
Seed and Transition are one logical modification spanning two files.

Commit digest (SHA-256, domain `north-conversations/commit/v2`): update
with the domain string, then length-frame (`u64` little-endian length
prefix) each of: conversation UUID bytes, segment UUID bytes, commit
record UUID bytes, commit sequence (`u64` LE framed), operation UUID
bytes, previous/revision/content revisions (`u64` LE framed each),
committed-at RFC 3339 bytes, record count (`u64` LE framed), canonical
kind JSON bytes, request-digest hex bytes, and finally each transaction
record's exact line bytes including LF, framed in order.

Request digest (SHA-256, domain `north-conversations/request/v2`): framed
modification kind tag, operation UUID, target conversation/segment/successor
UUIDs, expected content revision where applicable, name or message-ref and
boundary bytes where applicable, and for each supplied message its item
UUID, canonical `serde_json` message bytes, domain-tagged canonical
`provenance` bytes (`north:message-provenance:v1`), and optional evidence bytes.
Two requests reusing an `OperationId` with identical messages but different
provenance produce `StoreError::OperationConflict`. Timestamps and physical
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
segment with fresh item identities, preserved `MessageProvenance` and
`MessageEvidence`, and `SegmentOrigin::Fork` provenance;
it works after the source is deleted. Revert publishes such a prefix as a
successor segment inside the same conversation (`SegmentOrigin::Revert`),
preserving `MessageProvenance` and `MessageEvidence` and leaving all earlier
segments untouched. Delete records a durable retired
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

## Historical navigation

`get` returns active information. `snapshot` returns the commit position of
one segment. `segment_info(conversation, segment, wait)` returns the published
metadata of any committed segment, so a consumer can start at
`SegmentId::root(conversation)` and follow `metadata.next` to inspect the whole
published chain; the active segment is the final segment without a successor.
Absent conversations or segments are `Ok(None)`; corruption stays typed.

Prepared but unpublished successor files are never exposed. Historical
`MessageRef` values remain resolvable through `resolve` while their segment is
published, and a missing reference is `Ok(None)`, not a failure.

## Later consumers

Agent Loop, Compaction, Multiagent and other extensions consume the same
typed service: they decide when to compact or which messages remain operative
and call `transition` with the replacement history they prepared. Conversations
performs no summarization, model selection or agent decisions.

## RAEP operations

The native extension also contributes three session-scoped RAEP operations
through `north.operations.contribute`:

- `north.conversations.create` `0.1.0` (`Mutating`, `Idempotency::RequestId`):
  input `{"name": "..."}`; output `{"conversation":"<id>","name":"..."}`. The
  conversation and logical operation identities are derived deterministically
  from the exact RAEP invocation, so an exact retry reuses the original stored
  receipt or reports a conflict for different content. They are never derived
  from the RAEP session identity.
- `north.conversations.list` `0.1.0` (`ReadOnly`, `Idempotency::Natural`):
  input `{"after"?: "<conversation-id>", "limit"?: N}`; output
  `{"conversations":[{"conversation":"<id>","name":"...","unavailable":false}],"next"?: "<id>"}`.
  `limit` defaults to 64 and is bounded to `1..=256`.
- `north.conversations.read` `0.1.0` (`ReadOnly`, `Idempotency::Natural`):
  input `{"conversation":"<id>","after"?: <sequence>,"limit"?: N}`; output one
  bounded page of committed entries with `sequence`, `role`, `provenance`,
  optional `extension`, `text`, `tool_calls` (`call_id`, `name`, `arguments`),
  `tool_results` (`call_id`, `is_error`, `text`), `truncated`, and `next` when
  more remain. Reads use one consistent snapshot, are non-destructive and may
  run concurrently. Only text parts and tool call/result projections are
  returned; reasoning, media bytes and continuity material are not exposed.

Bytes and quantities are bounded: `limit` is `1..=256` (default 64), each
projected field is capped at 64 KiB, and one read page is capped at 256 KiB of
encoded cost. A shortened field sets `truncated: true`; when the page budget
stops the page, `next` resumes after the last returned entry.
Unknown conversations fail with `NotFound`; unreadable listings are isolated
with `unavailable: true`; storage failures map to typed RAEP errors without
leaking paths or payloads.

Authority is the host's single authenticated owner and session scope.
Conversation identity is independent of RAEP `SessionId` and `AttachmentId`:
any authorized session of the host owner can create, list or read the same
persisted conversations. There is no per-conversation ACL and no new
conversation/history system. The stable wire DTOs and exact operation names
live in `north_conversations::contract` (North core); the extension registers those exact
types so RAEP derives the schemas from the same contractual source.
