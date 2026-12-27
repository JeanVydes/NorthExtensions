# The native Agent Loop

`north-agent-loop` is an optional North extension that orchestrates one
conversational execution. An agent is a definition of behavior, a conversation
is a persistent sequence of native messages, a model binding is authorized by
North, and tools are supplied by independent providers. The loop coordinates
them and owns nothing that already has an owner.

## Ownership

| Concern | Owner |
| --- | --- |
| Model bindings, provider authentication and transport, inference admission, execution identity, supervision, settlement, cancellation | North (`north-inference-api`) |
| Native messages, parts, requests, generation parameters, reasoning, tool registry and execution contracts | Norte SDK (`norte-core`) |
| Agent identities, definitions, instructions, model and tool selection, consumer-scoped resolution | `north-agents` |
| Conversation identities, writer ownership, commits, persisted history, storage locking and recovery | `north-conversations` |
| Tool provider contract, discovery, provenance, alias resolution, registry composition | `north-tools` |
| Individual executors, their confinement, workers and effect-specific checks | each tool provider |
| One conversational execution: agent selection, writer ownership, history loading, request projection, inference reception, assistant preservation, tool orchestration, result commits, interrupted-call recovery, loop limits, shutdown | `north-agent-loop` |

The loop never receives a supervisor, a store, a provider client or a RAEP
transport. It consumes only the public contracts injected at initialization.

## Dependency diagram

```
north-agent-loop
├── north-extension-api   (service contracts, ExtensionContext)
├── north-inference-api   (InferenceService, ModelCatalog)
├── north-agents          (AgentRegistry, AgentDefinition, ResolvedAgent)
├── north-conversations   (ConversationStore, ConversationWriter)
├── north-tools           (ToolProviderContract, ToolSnapshot)
├── north-operation-api   (host operation capability; contract types only)
└── norte-core            (native messages and requests)
```

`north-runtime`, `north-daemon`, `north-extension-host`, stores, RAEP carriers,
concrete provider adapters and ICR are absent from the loop's production
dependencies. `north-operation-api` is a North contract that re-exports RAEP's
operation primitives; the loop never holds a registry or a supervisor.

## Installing the extension

Declare the extension in the daemon configuration like any other native
extension (Git source syntax):

```toml
[extensions.agent-loop]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<integrated-revision>"
package = "north-agent-loop"
```

It requires the following services:

- `north.agents.registry` 0.1.0, exactly one.
- `north.conversations.store` 0.2.0, exactly one.
- `north.inference.catalog` 1.0.0, exactly one.
- `north.inference.execute` 1.0.0, exactly one.
- `north.tools.provider` 1.0.0, zero or more.
- `north.operations.contribute` 0.1.0, exactly one (host-provided).

It provides:

- `north.agent-loop.execute` `0.2.0` (`AgentLoopContract`, published via
  `ExtensionContext::publish_scoped` with fail-closed operator authorization,
  and also exposed as a principal-authenticated supervised RAEP operation of
  the same name and version supporting text and multimodal native `parts`).
- `north.agent-loop.external-input` `0.1.0` (`ExternalInputContract`, published
  via `ExtensionContext::publish_scoped` so each consuming extension is bound
  permanently to its host-authenticated `ExtensionId` and enforced against
  per-conversation operator grants).

The host inference grants are ordinary extension grants, for example:

```toml
[extension_grants."north.agent-loop"]
bindings = ["primary"]
```

No deployment identity, credential or sampling parameter is configured in the
loop.

## Configuration

`<extension-directory>/config.toml` is optional. Every section and field has a
documented default; unknown fields are rejected.

```toml
[execution]
max_concurrent_runs = 8
max_inferences = 32
max_tool_calls = 64
timeout_ms = 300000
writer_wait_ms = 30000
settlement_timeout_ms = 10000

[history]
page_size = 64
max_messages = 4096
max_bytes = 16777216

[inference]
max_part_bytes = 262144
max_total_bytes = 4194304
max_parts = 256
max_continuity_bytes = 1048576

[tools]
max_output_bytes = 1048576
max_total_output_bytes = 4194304
max_output_parts = 128

[queue]
max_pending_per_conversation = 32
max_total_pending = 512

[observation]
max_retained_executions = 256
max_events_per_execution = 512
max_bytes = 524288

[retry]
max_retries = 3
base_delay_ms = 1000
max_delay_ms = 30000

[authority]
# Fail-closed defaults: no extension may act on behalf of a human user or
# deliver external inputs unless explicitly granted here.
interactive_extensions = []
# [[authority.external_inputs]]
# extension = "example.notifier"
# conversations = ["<conversation-id>"]
# # or all_conversations = true
```

Limits are validated at startup: zero is rejected where a positive value is
required, every value has a finite maximum, and cross-field constraints
(`writer_wait_ms <= timeout_ms`, `max_part_bytes <= max_total_bytes`,
`max_continuity_bytes <= max_total_bytes`,
`max_output_bytes <= max_total_output_bytes`) are enforced. An explicit
operator value is never silently clamped.

The file must be a regular file. Symlinks, FIFOs and other special files are
rejected, as are files over 64 KiB, invalid UTF-8 and unknown fields. The
absence of the file uses defaults and needs no writable directory.

## Consuming the service

Another extension requires the contract during initialization:

```rust
use north_agent_loop::{
    AgentLoopContract, DeliveryPolicy, InputId, SubmitRequest, WakePolicy,
};
use north_conversations::{ConversationId, ItemId, OperationId};
use norte_core::Message;

let loop_service = context.require::<AgentLoopContract>()?;
let receipt = loop_service
    .submit(SubmitRequest {
        conversation: ConversationId::from_str("...")?,
        agent: None,
        input: InputId::generate(),
        operation: OperationId::generate(),
        item: ItemId::generate(),
        message: Message::user("hello"),
        delivery: DeliveryPolicy::Submit,
        wake: WakePolicy::WakeIfIdle,
    })
    .await?;
```

Independent extensions delivering background or external inputs (such as future
Shell or multiagent extensions) require `ExternalInputContract` (`0.1.0`) and
receive an `Arc<dyn ExternalInput>` bound by North to their authentic
`ExtensionId`. Committed messages always stamp
`MessageProvenance::Extension(authenticated_id)` while preserving native
`Role::User`; callers cannot forge human, model, or another extension's
provenance.

The caller creates the conversation through Conversations first. `operation`
and `item` are caller-owned stable identities for the initial user-message
commit: retrying the same submission reuses them, and a committed submission is
never silently resumed into another inference or tool execution.

All producers share the 64-part and 4 MiB decoded input limits. The encoded
message, including metadata, must fit in 8 MiB. Pending messages together
must fit in the configured history byte budget. Removal frees the reservation.
Use `submit` for asynchronous queuing. A rejected `run` leaves no pending
input. Abandoning a duplicate observer leaves the original owner in control.

While the input fingerprint is retained, reconciliation checks the complete
request, including agent and delivery policy. A committed input still running
returns `duplicate-active`. A retained failure returns `duplicate-failed`
with the original execution ID and termination. After eviction the loop
resolves the stable item in the active segment and compares native content
and provenance. A match returns `duplicate-historical` with a reference only.
The store cannot recover an expired execution, agent or delivery policy.
Callers must reuse the original operation and item identities.

## Agent selection

Selection happens for every execution. `agent: Some(id)` selects exactly that
definition; `None` uses `AgentRegistry::default_agent()` and never the first
definition. There is no persisted active agent: the same conversation can be
used by different agents and different models on successive runs.

The selected definition is resolved against the consumer's authorized model
catalog and the run's immutable tool snapshot. Instructions are projected once
per request as a native system message; they are never appended to the
conversation.

## Tools

`ToolSnapshot::collect_with` consults each injected provider exactly once per
run. A later run observes provider changes. Tool identity keeps the real
extension provenance; an alias changes only the model-facing name.

Within one assistant batch, calls execute sequentially in model order. Each
assistant message is committed before any tool executes, and each authorized
result is committed before the next call starts. A requested tool that is not
in the effective snapshot is closed with a fixed native error result; it never
executes an unrelated tool. Duplicate call identifiers are rejected before any
effect.

## Native assistant messages

The settled `Accumulated` is materialized into a complete native `Message`:
every part is preserved, the effective `ModelRef`, finish reason, usage and
status are recorded in `MessageOrigin`, and the generation identity uses the
SDK's native constructor. A response without terminal finish information is an
invalid model response, never a fabricated success. Truncated, refused,
filtered and cancelled responses are persisted with their real status and are
never reported as completed.

## Interrupted tool-call recovery

Before a new user message is committed, the loop scans committed history with
native types. Every tool call without a committed result is closed with a
fixed error result:

> The tool execution was interrupted. Its outcome is unknown and it was not
> retried.

Recovery never executes the historical call, never fabricates success, never
duplicates an already committed result, preserves call order, and is
idempotent: a second pass repairs nothing.

## Ordering and effects

For every iteration: history is authoritative; the user message is committed
before its inference; the assistant message is committed before any tool
effect; a tool result is committed before continuing inference. An unknown
commit outcome stops the run as `OutcomeUnknown`. Persistence retries reuse the
same operation, item, revision and content, and never retry inference or tools.
The loop does not claim exactly-once external effects.

## Cancellation

Each run observes caller cancellation, loop shutdown, one absolute monotonic
deadline and the native tool context. A pre-cancelled run performs no
inference. Cancellation during supervised inference stops waiting on the
settled result and reports the actual cause (`Cancelled`, `DeadlineExceeded` or
`ShuttingDown`). A cancelled admitted storage mutation is waited for, never
released early. One execution's cancellation does not cancel unrelated
executions.

## Concurrency

Admission is bounded by `max_concurrent_runs`; overload is an immediate typed
`Capacity` error, not an unbounded queue. Different conversations run
concurrently. Runs on the same conversation serialize through the existing
`ConversationWriter`, whose wait observes cancellation and the remaining
deadline. The loop holds no lock across an external await.

## Shutdown

Shutdown rejects new runs, cancels the loop-owned token (which reaches active
tool contexts and inference waits), waits for admitted storage mutations,
drains admitted runs and releases writers and permits before returning. The
loop does not report successful shutdown while owned effects are unaccounted.

## Historical continuity

The complete eligible history is projected into each native request. Provider
continuity remains owned by the inference service and SDK: the loop does not
reconstruct deployment fingerprints, strip opaque tokens or edit historical
messages. A host rejection of incompatible continuity is propagated as a
typed failure.

## Streaming inference and bounded observation

`InferenceService::infer_stream` provides supervised native `StreamEvent`
deltas, host `ExecutionId` correlation, bounded backpressure with gap
reporting, delivery-time revocation enforcement, and partial usage recovery on
cancellation or stream failure. The loop forwards provisional deltas, tool
progress chunks, phase transitions, and terminal outcomes into an event- and
byte-bounded per-execution observation ring (`max_events_per_execution`,
`max_bytes`). Opaque provider continuity tokens are never exposed in
observations, and terminal outcomes or errors remain immutable across repeated
reconciliation queries.

On cancellation or a terminal stream error after retries are exhausted, the
loop waits for the admission receipt and settles the stream. Recoverable text,
reasoning and media are committed with model provenance, `MessageStatus::Interrupted`,
and the real termination reason (`FinishReason::Cancelled` on cancellation or
`FinishReason::Other("stream_error")` on terminal provider/transport failure),
excluding unverified continuity and unfinished tool calls. If committing that
partial message would exceed the explicit history limits, it is not committed
(marking a stream gap with `committed_message = None`) and the original
cancellation or inference error is preserved. The execution retains attempt
accounting and terminal status separately from the event ring; `[observation].max_bytes`
bounds the retained ring event entries (including dynamic strings, usage
extension maps, attempt records, and retained `ToolAccess` handles), while the
single per-execution summary is bounded by `max_retained_executions` and
`max_inferences` + `max_retries`. RAEP exposes typed event fields, part
indices, call IDs, references and token counters. Opaque vendor data stays
local. A live provider grant gates progress at emission and replay. A withheld
record advances the cursor and sets the gap flag.

Provider transport retries reported on errors and scheduled loop retries consume
one shared budget per inference step. The official North daemon disables
internal HTTP transport retries (`TransportPolicy::without_retries()`); custom
`InferenceService` implementations are not pre-bounded by `InferenceRequest`,
so they should disable internal retries or report them accurately on failure.
A provider delay beyond the configured maximum or remaining deadline ends the
attempt without an early retry.

## Authority model

North's daemon is explicitly single-owner. One `Owner` (principal and scope)
is configured per instance, and one bearer credential authenticates as
exactly that principal: the RAEP access adapter holds a single principal and a
single credential, and its authorizer requires the authenticated principal to
equal the configured one. Operation behavior admission re-checks that the
invocation principal is the host owner and rejects any tenant-qualified
principal.

Conversations has no per-conversation principal or session association. Its
store instance is created once inside the daemon's extension directory and is
therefore scoped to that owner. Every authorized session of the owner shares
the same conversation space by design; there is no second authority inside one
instance to mix. A future per-conversation ACL would be a new Conversations
ownership contract, not an implicit guarantee of this loop.

## The RAEP operation

The stable wire contract (`WireCommand`, `WireResponse`, `WireEvent`, exact
name and version) is owned by `north_agent_loop::wire_contract`, a module inside `north-agent-loop`.
crate with no server implementation, store, tool provider or runtime
dependency. The extension uses those exact types so RAEP derives the schemas
from the same contractual source. See [contracts](contracts.md).

The loop contributes its own `north.agent-loop.execute` RAEP operation through
the generic host capability `north.operations.contribute`. The host owns the
operation registry, derives the runtime execution identity, performs behavior
admission and delivers the result; the loop source only registers a typed
handler and states which scope checks it authorizes. Discovery on the server
resource and session-scoped invocations of the exact operation are permitted;
the host independently enforces its grants and revocation.

## Migration status

The former `north-agent-host` crate and its Savant fixture were retired. Their
responsibilities were distributed to their owners: agent definitions to
`north-agents`, inference to `north-inference-api`, tool composition to
`north-tools`, history to `north-conversations`, RAEP exposure to the generic
host operation capability. The [filesystem decision](confined-files.md) records the future extension boundary.
The calculator remains test-only. Functional coverage lives in the extension
integration tests under `crates/north-agent-loop/tests/`.

## Limitations

- Tool effects are not exactly-once across process failure; an interrupted
  call is reconciled as unknown, never retried.
- Native extensions are not sandboxed by the loop; confinement belongs to each
  tool provider and to the host.
- The loop preserves durable conversation history; it does not claim durable
  resumption of an in-flight model stream.
