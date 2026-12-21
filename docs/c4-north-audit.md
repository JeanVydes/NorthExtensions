# North operation audit for C.4

The reviewed range is North `90a2933a8c813df63a3504270f51ada2ff31e8f9` through
`1f74fb465a21f5698d025d96beeb554e1b3eb9cd` on PR 86. The review covers the
operation API, host services, daemon registration and admission, supervisor
settlement, and the inference provenance changes in that range.

## Findings and corrections

| Boundary | Implementation and evidence |
| --- | --- |
| Registration | The host constructs a capability for the actual extension manifest. The registrar exposes typed RAEP registration only. The resulting single contract must match a manifest declaration by name and version. A failed or multi-contract contribution poisons composition. The registry is closed at finish. |
| Conflicts | RAEP registration rejects duplicate contract identities. The host rejects failed contributions and never publishes the partially assembled registry. Resolve conflicts by removing or reconfiguring an installed contributor. |
| Readiness and rollback | Extension initialization precedes serving. Failed initialization unwinds started extensions through the extension host. The generated daemon composition test exercises the registered operation after readiness. |
| Discovery and grants | The RAEP scope check combines the contributed source's authorization with host authorization. Discovery and invocation recheck the capability; shutdown revokes it. The host does not name an agent loop. |
| Principal and session | The daemon accepts its configured owner principal and no tenant. A session-scoped invocation must refer to an existing session of that owner. RAEP additionally checks the controller lease for Invoke. Conversations are scoped to the daemon owner and shared by that owner's authorized sessions. |
| Admission and identity | `service/operations/admission.rs` derives bounded runtime identifiers from the RAEP invocation identity and commits the RAEP fingerprint into the submission fingerprint. The existing supervisor admits the behavior. A replay cannot deliver a transient result and returns an unknown outcome. |
| Cancellation and settlement | The runtime signals the behavior token and continues awaiting the same work future. `cancellation_waits_for_the_behavior_to_settle` controls physical completion. This does not forcibly terminate arbitrary Rust work. |
| Delivery and observation | A fresh admission owns a one-use result receiver. Missing delivery and replay return an unknown outcome. Supervisor observations remain the lifecycle authority. The loop separately holds its permit and writer until its work settles. |
| Shutdown and bounds | Host revocation prevents new contributions and scope checks. The supervisor drains admitted work. Contributions are capped at 16, operation identity inputs are bounded by RAEP, and diagnostic text is bounded. The loop bounds its own runs, history and outputs. |
| Disclosure | RAEP returns typed errors; loop tool failures are projected to safe model-facing results. Host admission errors are bounded and control characters removed. Trusted extension code remains within the host process. |
| Continuity | The original per-process provenance cache lost valid native tokens on restart. The host now persists bounded, HMAC-authenticated token hashes scoped to extension and deployment, under an exclusive instance lock. Invalid signatures or a changed credential fail startup. Unknown or mismatched tokens are rejected. |

## Evidence

- `north-daemon::operations::heterogeneous_reads_use_the_public_daemon_registry`
  exercises discovery, three typed contracts, malformed input, session
  isolation, authorization revocation and shutdown over the public transport.
- `north-runtime::storage::embedded::behavior_settlement::cancellation_waits_for_the_behavior_to_settle`
  exercises cancellation while work remains blocked.
- `service::operations::tests::duplicate_contributions_poison_composition`,
  `undeclared_and_multiple_operations_poison_composition` and
  `revoked_or_closed_handles_cannot_register` exercise the host registrar.
  The existing retained-result cancellation test verifies the default
  behavior still drops its future on cancellation.
- `north-agent-loop::resolution::missing_required_dependencies_reject_composition_before_readiness`
  exercises missing dependencies through the extension host.
- `north-agents::composed_host::composed_loop_executes_through_raep_and_reopens_after_process_restart`
  exercises the actual generated daemon, owner sessions, persisted native
  history and rejection of a tampered continuity ledger.

The ledger depends on a private, stable instance directory and credential.
It does not protect against rollback by a privileged local actor. Its finite
capacity fails closed. It stores provenance, not execution recovery state.
The authorization model is one owner per daemon, not per-conversation ACLs.

## Legacy host coverage by owner

| Former responsibility | Current owner and evidence |
| --- | --- |
| Invocation authority and execution identity | North's RAEP controller gate and supervisor admission. The public daemon registry test rejects a different session and revoked grants. |
| Inference authority and parent/child lifecycle | North binds authorized models and tracks supervised children. The North native inference service test covers incompatible continuity and observation of child executions. |
| Tool-specific grants | Agents resolves explicit tool selectors against authenticated provider identities. Tools preserves aliases and checks live provider permission before execution and disclosure. |
| Revocation and disclosure | A provider may revoke each original tool name. The native registry checks the grant before and after execution, and the loop rechecks before disclosure. `revoked_tool_results_are_never_disclosed_or_reexecuted` holds a physical worker across revocation and verifies a safe repair. |
| Cancellation and capacity | The loop retains its writer and permit while tools settle; the provider owns physical worker permits. The abandonment and shutdown tests exercise a blocking worker with explicit release. |
| Filesystem confinement | The optional Linux provider pins its root, rejects traversal, links, mount crossings and special files, bounds reads, and checks cancellation and revocation. See [Confined file reads](confined-files.md) and `confined_reads_pin_the_root_reject_aliases_and_revoke`. |
| Calculator and external smoke | Calculator effects remain fixture-only. The deterministic HTTP/SSE witness exercises actual transport and RAEP without paid provider calls. |

Providers remain responsible for stopping their own physical work when a grant
is revoked. A provider with fixed grants may use the default `permits`
implementation. Revocation cannot retract data already delivered to a model.
