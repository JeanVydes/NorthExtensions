# Architecture

NorthExtensions is a separate consumer workspace. The dependency direction is explicit composition → agent loop + public North runtime/host + public Norte SDK and RAEP. North has no dependency back to this project. Extension provenance, packaging, installation, activation and permission are independent.

| Owner | Responsibilities |
| --- | --- |
| Agent loop | Build typed generation requests, consume native results, decide when to continue, call explicitly granted tools, preserve the context needed for the next inference, and produce a bounded final result. |
| Conversations | Own persisted conversational content behind the `ConversationStore` trait: typed identities, commit-grouped JSONL segments, snapshots, fork/revert, deletion, and corruption isolation. It is published to other extensions as a typed service by the native extension host; it never executes agents or inferences and stores no agent configuration. See [conversations](docs/conversations.md). |
| Agents | Own declarative agent definitions, instruction content, the `AgentRegistry` service contract and consumer-scoped resolution against a consumer's authorized model catalog and authenticated tool snapshot. Definitions are inert data; Agents performs no inference, executes no tool and owns no conversation, history or execution. See [agents](docs/agents.md). |
| [Filesystem](docs/filesystem.md) | Share one SDK LocalFileSystem and publish native declarations through north.tools.provider. The search root does not confine file access. |
| North host and runtime | Authenticate callers, authorize scoped actions, admit work, supervise owned executions, observe committed state, and settle outcomes. No automatic agent policy. |
| Norte SDK | Model bindings, native generation/continuity and provider transports. No parallel SDK wire or tool event model. |
| RAEP | Official control plane and remote wire. Register typed handlers once through its existing registry; do not duplicate discovery or dispatch. |

The first tool is signed integer multiplication with checked, typed input and an exact result. It has no external effects and checks an explicitly delivered capability at use. Revocation of a tool capability does not automatically cancel an execution. A read capability does not confer administration, and a remote client is not a host operator.

Norte Code PR #39 is read-only evidence. Reuse its native replay-selection rules and adapt its bounded generation loop and tool-call ID correlation. Do not import its Service, scheduler, domain ledger, session facade or speculative Finish fallback. This workspace owns no universal agent or workflow service; conversational persistence belongs specifically to the composable Conversations capability above, not to the runtime core.

## Binding and authority boundary

An extension chooses the content of a turn, never the provider client. The
trusted application resolves and authorizes a deployment per inference, using
the SDK and applicable ICR evidence. An SDK model reference is an identity,
not a credential, grant or permission to replay opaque history. The host is
responsible for provenance when importing continuity or issuing another grant.
North checks the effective binding, supervises effects and owns settlement.
A behavior without inference needs no model. Tool authorization and revocation
remain independent of inference grants, discovery and caller authentication.

The [Agent Loop](docs/agent-loop.md) is an installable native extension. It
receives only typed services through the extension context; it never resolves
a named API key or configures transport. Its RAEP operation is contributed
through the generic host operation capability, which owns registration,
authorization, execution identity, admission and result delivery. A valid
service reference is not permission to read the environment. Do not pass
credentials or unrestricted environment access through a capability.

CI walks Cargo's resolved normal and build dependencies with all features
and targets, checks SDK provenance including tests,
and lints resolved calls to credential and inference entry points. These
checks prevent accidental coupling. They are not an isolation boundary for
untrusted native code, build scripts or procedural macros. Review actual
data flow, deployment commitments and grant checks independently.

The published SDK's neutral `norte-tools` includes a browser dependency on
`norte-http` (and thus `reqwest`) on native targets even for read-only use.
Only those exact indirect edges are permitted. They grant no provider access;
the extension must not construct network clients or infer from a raw model.
