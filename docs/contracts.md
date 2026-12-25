# Public client contracts

Official extensions that expose RAEP operations publish their stable wire
contract in a dedicated, dependency-light crate. The owning extension and any
future Rust client adapter use the same Rust types, and RAEP derives the
operation input/output JSON Schemas from those exact types at registration
(`OperationRegistry::register` -> `schemars` Draft 2020-12).

Contract crates are libraries, not installable extensions: they carry no
`extension.toml`, no store, no tool provider, no daemon and no execution
runtime. North never depends on them and does not name any of their contracts;
`north-cli` remains generic and discovers operations through `DiscoveryResult`.

| Contract crate | Owner extension | Exact contracts | Scaling dependencies |
|---|---|---|---|
| `north-agent-loop-contract` | `north-agent-loop` | `north.agent-loop.execute` `0.2.0` | `serde`, `schemars` |
| `north-shell-contract` | `north-shell` | `north.shell.query` `0.1.0`, `north.shell.jobs` `0.1.0` | `serde`, `schemars`, `uuid`, `thiserror` |
| `north-compaction-contract` | `north-compaction` | `north.compaction.compact` `0.1.0`, `north.compaction.status` `0.1.0` | `serde`, `schemars` |
| `north-conversations-contract` | `north-conversations` | `north.conversations.create` `0.1.0`, `north.conversations.list` `0.1.0`, `north.conversations.read` `0.1.0` | `serde`, `schemars` |

Each crate exports its exact operation name and version constants and typed
DTOs, plus schema helpers (`*_input_schema`, `*_output_schema`) derived from
the same types. Examples:

- `north_agent_loop_contract::{EXECUTE_NAME, EXECUTE_VERSION, WireCommand, WireResponse, WireEvent}`
- `north_shell_contract::{QUERY_NAME, QUERY_VERSION, JOBS_NAME, JOBS_VERSION, JobQuery, JobControl, JobResponse}`
- `north_compaction_contract::{COMPACT_NAME, COMPACT_VERSION, STATUS_NAME, STATUS_VERSION, CompactWireInput, CompactWireOutput, StatusWireInput, StatusWireOutput}`
- `north_conversations_contract::{CREATE_NAME, CREATE_VERSION, LIST_NAME, LIST_VERSION, READ_NAME, READ_VERSION, CreateConversationInput, CreateConversationOutput, ListConversationsInput, ListConversationsOutput, ReadConversationInput, ReadConversationOutput}`

## Ownership and stability

The extension crate that owns an operation owns its contract crate and is the
only producer of that operation's schema. Internal server types stay private:
the contract exposes only the stable JSON request/response/event shapes (for
example, `north-shell` keeps its `JobRegistry`, process supervision and VS
renderer private; `north-agent-loop` keeps its coordinator, service and
execution machinery private).

A client can depend on a contract crate without linking the server
implementation, its stores, tools or execution dependencies. `north-shell`
maps between the contract types and Norte SDK types at its boundary instead of
forcing SDK/tool dependencies into the contract.

Schemas and future language bindings (TypeScript, WASM, etc.) must be generated
from this contractual source rather than handwritten per client. No generator
infrastructure is implemented yet; that belongs to block 4.

## Client-side composition

The generic RAEP client (in North) knows only `DiscoveryResult`,
`OperationDescriptor` exact identities/schemas and generic RAEP resources,
attachments, events, replay and cancellation. Specialized client behavior is
an optional adapter in the composition that depends on the relevant contract
crate(s) and on North/RAEP public client crates, never the reverse. A new
extension adds its own contract and adapter without changing the generic
client core or other extensions' adapters.
