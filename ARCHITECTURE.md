# Architecture

NorthExtensions is a separate consumer workspace. The dependency direction is explicit composition → optional extensions → public North core contracts/runtime/host + public Norte SDK and RAEP. North has no dependency back to this project. Extension provenance, packaging, installation, activation and permission are independent.

| Owner | Responsibilities |
| --- | --- |
| Agent loop (`north-agent-loop`) | Optional native extension. Build typed generation requests, consume native results, decide when to continue, call explicitly granted tools, preserve continuity needed for the next inference, and expose `wire_contract` behind the `wire-contract` feature. |
| Conversations JSONL (`north-conversations-jsonl`) | Transactional JSONL persistence backend implementing North core's canonical `ConversationStore` contract: snapshots, fork/revert, deletion, bounded closed-segment cache, and corruption isolation. |
| Filesystem (`north-filesystem`) | Share one SDK `LocalFileSystem` and publish native Read, Write, Edit, and Search declarations through North core's `north.tools.provider` contract. Host OS permissions apply without sandbox isolation. |
| Shell (`north-shell`) | Supervised foreground/background/PTY shell job extension built on Norte SDK `ShellTool`, contributing `contract` DTOs and publishing tools through `north.tools.provider`. |
| Compaction (`north-compaction`) | Optional context-budget and compaction extension consuming North core's `ConversationStore` contract without owning conversation history or persistence. |
| North core (`north-agents`, `north-conversations`, `north-tools`, host, runtime) | Own canonical Agents, Conversations, and Tools domain contracts, authentication, scoped authorization, supervision, observation, and settlement. No built-in agent loop or product plugins. |
| Norte SDK | Model bindings, native generation/continuity, filesystem/shell primitives, and provider transports. No parallel SDK wire or tool event model. |
| RAEP | Official control plane and remote wire. Register typed handlers once through its existing registry; do not duplicate discovery or dispatch. |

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
