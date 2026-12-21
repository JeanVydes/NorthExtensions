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

The current adapter uses North's single behavior admission path. Only a fresh
parent receives an inference grant. Every child submission pairs its native
request fingerprint with a resolved SDK model and non-secret deployment
commitment supplied by the external host. The extension uses the native model
identity as opaque request data and delegates replay compatibility to the
native continuity contract. It does not select a provider, wire or credential.
Removing even the opaque identity would require a native request builder on
the bound inference capability, not a second request type in the extension.
The historical results above were not rerun for this extraction.

## Reproduce

The historical Savant smoke workspace was retired together with
`north-agent-host`. The evidence above belongs to the exact historical
revisions it names and is not reproduced by the current extension. Current
functional coverage lives in the Agent Loop integration tests under
`crates/north-agent-loop/tests/`, which use the real extension host, the real
Conversations storage, and scripted inference; they do not call a commercial
provider.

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
