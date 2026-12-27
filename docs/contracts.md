# Public client contracts

Official extensions and standard North domains that expose RAEP operations
publish their stable wire contracts directly as a module inside the owning
crate — never as a separate `*-contract` crate. The owning crate and any Rust
client adapter use the same Rust types, and RAEP derives the operation
input/output JSON Schemas from those exact types at registration
(`OperationRegistry::register` -> `schemars` Draft 2020-12).

North never depends on extension wire contracts and does not name any of their
operations; `north-cli` remains generic and discovers operations through
`DiscoveryResult`.

| Module | Owner crate | Exact contracts |
|---|---|---|
| `north_agent_loop::wire_contract` | `north-agent-loop` | `north.agent-loop.execute` `0.2.0` |
| `north_shell::contract` | `north-shell` | `north.shell.query` `0.1.0`, `north.shell.jobs` `0.1.0` |
| `north_compaction::contract` | `north-compaction` | `north.compaction.compact` `0.1.0`, `north.compaction.status` `0.1.0` |
| `north_conversations::contract` | `north-conversations` (North core) | `north.conversations.create` `0.1.0`, `north.conversations.list` `0.1.0`, `north.conversations.read` `0.1.0` |

Each module exports its exact operation name and version constants and typed
DTOs, plus schema helpers (`*_input_schema`, `*_output_schema`) derived from
the same types:

- `north_agent_loop::wire_contract::{EXECUTE_NAME, EXECUTE_VERSION, WireCommand, WireResponse, WireEvent}`
- `north_shell::contract::{QUERY_NAME, QUERY_VERSION, JOBS_NAME, JOBS_VERSION, JobQuery, JobControl, JobResponse}`
- `north_compaction::contract::{COMPACT_NAME, COMPACT_VERSION, STATUS_NAME, STATUS_VERSION, CompactWireInput, CompactWireOutput, StatusWireInput, StatusWireOutput}`
- `north_conversations::contract::{CREATE_NAME, CREATE_VERSION, LIST_NAME, LIST_VERSION, READ_NAME, READ_VERSION, CreateConversationInput, CreateConversationOutput, ListConversationsInput, ListConversationsOutput, ReadConversationInput, ReadConversationOutput}`

## Ownership and stability

The crate that owns an operation owns its contract module and is the only
producer of that operation's schema. Internal server types stay private: the
contract exposes only the stable JSON request/response/event shapes (for
example, `north-shell` keeps its `JobRegistry`, process supervision and VS
renderer private; `north-agent-loop` keeps its coordinator, service and
execution machinery private).

`north-conversations` is owned by North core; `north-conversations-jsonl`
implements `ConversationStore` without redefining the domain or wire contract.
`north-compaction`, `north-filesystem`, and `north-shell` remain optional
extensions depending only on the canonical North core contracts.

## Client-side composition

The generic RAEP client (in North) knows only `DiscoveryResult`,
`OperationDescriptor` exact identities/schemas and generic RAEP resources,
attachments, events, replay and cancellation. Specialized client behavior is
an optional adapter depending on the owning crate's contract module and on
North/RAEP public client crates, never the reverse.
