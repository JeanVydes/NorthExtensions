# C.4 corrective audit

North PR 86 is pinned to `f3958bfff3e15d410bab7a50ecbc27794f5bc8f6`.
The implementation is North `959369b20df0647aa278fca8058550cc539f1c41`;
North `d44382ddef70190ab1fbe6efd5483723ebb42e88` adds continuity boundary tests.
North `b52087301c452eabc08fc6a5879972af75d9b0b1` restores staged composition tests
and preserves admission error categories. North `6664bfbfc5b46e41cee88c982020a32b1e9e1c7e`
keeps authentication tags opaque to consumers.
NorthExtensions changes and their tests are in the commit containing this
audit. The PR descriptions identify the exact candidate heads and hosted runs.

| Finding | Owner, source and symbol | Evidence and limits |
| --- | --- | --- |
| C4-L01 | North `crates/north-daemon/src/inference/provenance.rs`, `Provenance::issue` and `verify`; `signing_key.rs`, `SigningKey`. NorthExtensions `crates/north-conversations/src/evidence.rs`, `MessageEvidence`. | `north-daemon::continuity_evidence::evidence_binds_extension_deployment_and_native_tokens_across_reopen` covers 4,100 identities, earlier proof reuse, wrong extension/deployment, tampering, missing and duplicate proofs, and oversized tokens. The concurrent initialization and invalid/linked key tests cover key handling. No token ledger is created. Persistent key protection depends on the private instance directory. Embedded hosts without a directory use an ephemeral key. |
| C4-L02 | North `crates/north-daemon/src/inference/service.rs` and `provenance.rs`, bounded signing and verification. | The same continuity test exercises issuance without per-result persistence. Key initialization is performed at startup. No historical token lock is used. |
| C4-L03 | North `crates/north-inference-api/src/continuity.rs`, `MessageProof`; `provenance.rs`, `verify`. NorthExtensions `crates/north-conversations/src/storage/jsonl/transaction/append.rs` and `crates/north-agent-loop/src/execution/inference.rs`. | `north-conversations::evidence::evidence_survives_fork_revert_and_source_deletion` covers persistence and independent forks. The composed loop test covers real daemon restart. A proof authenticates native token issuance for a deployment, without authenticating ordinary message content or granting access. Legacy records remain readable and unproven token replay is rejected. |
| C4-L04 | North `crates/north-operation-api/src/registrar.rs`, `register_read_only`, `register_supervised`, `SupervisedAdapter`; `crates/north-daemon/src/service/operations.rs`, `OperationHandle::contribute`; `crates/north-runtime/src/supervisor/behavior.rs`. NorthExtensions `crates/north-agent-loop/src/operation.rs`. | `north-daemon::operation_composition::{valid_registration_is_published,duplicate_registration_poison_prevents_publication,undeclared_registration_poison_prevents_publication}` passed through the extension host. `north-operation-api::registration::read_only_registration_rejects_mutations_and_duplicates`, `north-runtime::storage::embedded::behavior_settlement::cancellation_waits_for_the_behavior_to_settle`, and the composed loop test exercise registration, physical settlement and real RAEP invocation. Cooperative Rust work can delay shutdown. |
| C4-L05 | NorthExtensions `crates/north-agent-loop/src/execution/tool_authority.rs`, `authorize`; `execution/tools.rs`; `crates/north-tools/src/provider.rs`, `permits_disclosure`. | `north-agent-loop::disclosure::committed_results_require_live_original_provider_on_every_dispatch` uses a commit barrier, same-name providers, reopening and an agent switch. Restoring the original grant permits reuse without reexecution. `abandonment::revoked_tool_results_are_never_disclosed_or_reexecuted` covers revocation before settlement. Authorization linearizes immediately before inference dispatch. |
| C4-L06 | North `crates/north-runtime/src/supervisor/behavior.rs`, private cancellation policy; `crates/north-daemon/tests/continuity_evidence.rs`; NorthExtensions `scripts/architecture.py`. | Targeted Clippy and architecture checks cover the source rules. New tests live under tests directories. No production visibility was widened for the tests. |
| C4-L07 | NorthExtensions `crates/north-agent-loop/tests/fixtures/confined_fs.rs` and `tests/confined_reads.rs`; production crate removed from `Cargo.toml` and `Cargo.lock`. | `north-agent-loop::confined_reads::confined_reads_pin_the_root_reject_aliases_and_revoke` exercises the native Read tool using Linux-only test infrastructure. The future official extension must reuse SDK implementations. |

The host owns supervision, grants and admission. Extensions remain trusted
in-process code. Previously delivered data cannot be retracted. The authorization
model is one daemon owner, and a privileged local actor can roll back private
instance state. Hosted CI is the complete verification gate.
