# Architecture

NorthExtensions is a separate consumer workspace. The dependency direction is explicit composition → agent loop + public North runtime/host + public Norte SDK and RAEP. North has no dependency back to this project. Extension provenance, packaging, installation, activation and permission are independent.

| Owner | Responsibilities |
| --- | --- |
| Agent loop | Build typed generation requests, consume native results, decide when to continue, call explicitly granted tools, preserve the context needed for the next inference, and produce a bounded final result. |
| North host and runtime | Authenticate callers, authorize scoped actions, admit work, supervise owned executions, observe committed state, and settle outcomes. No automatic agent policy. |
| Norte SDK | Model bindings, native generation/continuity and provider transports. No parallel SDK wire or tool event model. |
| RAEP | Official control plane and remote wire. Register typed handlers once through its existing registry; do not duplicate discovery or dispatch. |

The first tool is signed integer multiplication with checked, typed input and an exact result. It has no external effects and checks an explicitly delivered capability at use. Revocation of a tool capability does not automatically cancel an execution. A read capability does not confer administration, and a remote client is not a host operator.

Norte Code PR #39 is read-only evidence. Reuse its native replay-selection rules and adapt its bounded generation loop and tool-call ID correlation. Do not import its Service, scheduler, domain ledger, session facade or speculative Finish fallback. This workspace owns no universal agent, conversation, history, results or workflow service.
