# First functional agent loop

## What the live run proved

The North CLI sent one non-retryable, controller-authorized RAEP Invoke to a
loopback host explicitly composed with this extension. The host used the actual
North supervisor, a Memory store, and SubQ Savant `subq-savant-1.4` through the
published Norte SDK 0.1.0 Responses adapter. No provider mock participated.

| Observed fact | Result |
| --- | --- |
| Remote operations invoked | 1 |
| Native inference executions | 2 distinct IDs, both started and completed |
| Authorized multiplication calls | 1 |
| Native continuity events observed | 2 on the first child, 1 on the second |
| Final result of 12345 × 98765 | 1219253925 |
| Parent lifecycle | Started, then completed |

The loop forwards the original SDK assistant parts and tool call ID as permitted
by the SDK continuity adapter; the host observes committed lifecycle
events, not synthetic terminal flags. The live check observed provider-native
continuity events without logging their contents or asserting that every
provider protocol is exercised.

The exercised North source was `d7b3283e0966ed7666678284bc4ef13ae0aa4b10`
from [North #48](https://github.com/JeanVydes/North/pull/48). The original workspace
pin `333538df4e8e1ade3e0a3ff74e65edea043b608f` additionally corrects two
selectors in an existing metrics test; no runtime or CLI source changed.

The current host uses North's single behavior admission path. Only a fresh
parent receives an inference grant. Every child submission pairs its native
request fingerprint with the host-selected SDK model and non-secret
deployment digest. This host uses one fixed Responses deployment per turn;
it does not import history from other deployments. Change the deployment
digest when the effective endpoint, wire or policy changes. A deployment
digest is not a credential or an authorization grant.

## Reproduce

Build the North CLI at the workspace's exact North revision
(`cargo build --locked -p north-cli`) and build this workspace
(`cargo build --locked --workspace`). Supply a SubQ key through the local
`NORTH_PROVIDER_SUBQ_KEY` process environment, not a committed configuration.
Run:

```sh
python3 -B scripts/smoke_subq.py --north path/to/north --host target/debug/north-agent-host
```

The script makes only one RAEP invocation, does not retry failed work, limits
each model request and uses one local calculator. It redacts credentials,
does not preserve model payloads, and prints the tool count and execution
evidence. CI does not call Savant.

## Reuse and remaining limits

The audit reused the native replay-selection pattern from frozen Norte Code
`be34c802` in `runtime/request.rs` and adapted the bounded step/call-ID logic
from `runtime/turn.rs` and `runtime/tools.rs`. Neither the old Service nor a
second runtime, Store, tool registry, or protocol adapter was imported.

The composition is a trusted, explicit Linux loopback host; the default North
daemon still installs no extension. The fixed Savant binding is selected here
and does not establish ICR resolution for this host. Child authorization is
checked before asynchronous admission and before disclosure; no guarantee of
atomic commit fencing for external effects is claimed. Only a fresh invocation
receives the bounded, process-local result. There is no durable detachment,
result lookup after disconnect, dynamic load, or stabilized extension ABI.
