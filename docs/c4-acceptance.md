# C.4 acceptance evidence

This matrix reconstructs the handoff's requirements against the current
implementation. The handoff supplies explicit numbered groups for 03, 15–31,
38–45 and 52–60. Individual original criterion wording for the other IDs was
not available in the handoff or repository history searched. Their assignments
below are provisional mappings to documented invariants. Within grouped
requirements, individual labels are also an evidence-oriented allocation.
Confirm the original numbering before treating the matrix as a formal
sign-off. A passing test establishes the behavior named here, not an
unavailable original criterion.

Test references use the integration test target followed by the test name.
North references point to the pinned North revision. The composed loop E2E is
`north-agents::composed_host::composed_loop_executes_through_raep_and_reopens_after_process_restart`.
The filesystem test is
`north-agent-loop::confined_reads::confined_reads_pin_the_root_reject_aliases_and_revoke`.
The North runtime settlement test is
`cancellation_waits_for_the_behavior_to_settle`.

| ID | Reconstructed requirement | Evidence |
| --- | --- | --- |
| C4-01 | Contract identity and feature separation | contract::the_loop_service_has_one_canonical_identity; contract-only cargo check |
| C4-02 | Typed request and outcome | contract::a_user_request_is_built_from_native_identities; execution::one_text_turn_completes_and_persists |
| C4-03 | Reject missing required dependencies before readiness | resolution::missing_required_dependencies_reject_composition_before_readiness |
| C4-04 | Resolve selected agent | resolution::an_unknown_agent_is_rejected_before_inference_or_mutation |
| C4-05 | Resolve default agent | resolution::an_absent_selection_without_a_default_fails_explicitly |
| C4-06 | Resolve authorized model | resolution::generation_and_reasoning_settings_survive_resolution |
| C4-07 | Preserve generation parameters | resolution::generation_and_reasoning_settings_survive_resolution |
| C4-08 | Preserve reasoning request | resolution::generation_and_reasoning_settings_survive_resolution |
| C4-09 | Commit initial user message | execution::one_text_turn_completes_and_persists |
| C4-10 | Preserve native assistant message | classification::terminal_reasons_preserve_native_parts_and_origin |
| C4-11 | Bound inference iterations | limits::the_inference_limit_stops_before_another_request |
| C4-12 | Bound history without truncating | limits::a_history_bound_stops_a_run_without_discarding_history |
| C4-13 | Read all history pages | limits::pagination_reconstructs_one_contiguous_history |
| C4-14 | Expose generic operation contribution | operations::the_loop_contributes_one_authorized_operation |
| C4-15 | Compose independent tool providers | composition::aliases_preserve_provenance_and_discovery_occurs_once_per_run; composed loop E2E |
| C4-16 | Preserve authentic provider provenance | composition::aliases_preserve_provenance_and_discovery_occurs_once_per_run |
| C4-17 | Reject ambiguous overlapping names | composition::overlapping_names_without_aliases_are_rejected |
| C4-18 | Resolve explicit aliases | composition::aliases_preserve_provenance_and_discovery_occurs_once_per_run |
| C4-19 | Include selected tools | composition::aliases_preserve_provenance_and_discovery_occurs_once_per_run |
| C4-20 | Exclude unselected tools | composition::aliases_preserve_provenance_and_discovery_occurs_once_per_run |
| C4-21 | Handle unavailable tools | tools::an_unavailable_tool_is_closed_with_a_safe_result |
| C4-22 | Preserve call and result correlation | tools::a_tool_batch_executes_and_feeds_the_next_inference |
| C4-23 | Bound and disclose tool results safely | tools::executor_diagnostics_never_become_model_content; limits::the_tool_output_budget_is_aggregate_for_the_run; abandonment::revoked_tool_results_are_never_disclosed_or_reexecuted |
| C4-24 | Commit assistant before tool effect | persistence_faults::failed_assistant_commit_prevents_tool_effect |
| C4-25 | Failed assistant commit prevents effects | persistence_faults::failed_assistant_commit_prevents_tool_effect |
| C4-26 | Never repeat an uncertain effect | persistence_faults::uncertain_tool_result_commit_never_repeats_the_effect |
| C4-27 | Continue multiple turns | history::a_second_run_reconstructs_the_first_run_history |
| C4-28 | Use different agents | history::two_agents_share_one_conversation_without_a_persisted_association |
| C4-29 | Use different models | history::changing_models_preserves_native_continuity_for_host_validation |
| C4-30 | Preserve native continuity | history::changing_models_preserves_native_continuity_for_host_validation; composed loop E2E |
| C4-31 | Reject incompatible continuity | North extension_inference::native_inference_services; history::changing_models_preserves_native_continuity_for_host_validation |
| C4-32 | Reject repeated submission | history::an_already_committed_submission_is_never_executed_again |
| C4-33 | Reject conflicting identity | history::a_conflicting_operation_identity_is_rejected |
| C4-34 | Repair interrupted calls without effects | recovery::an_interrupted_call_is_closed_without_invoking_the_executor |
| C4-35 | Preserve existing tool results | recovery::a_committed_result_is_preserved_and_only_the_rest_is_repaired |
| C4-36 | Make repair idempotent | recovery::a_second_pass_repairs_nothing |
| C4-37 | Reject result preceding call | recovery::a_result_before_its_call_is_rejected_without_repair; malformed_history::malformed_causal_histories_are_rejected_without_inference |
| C4-38 | Reject deleted conversation after writer wait | writer_deletion::deleting_a_conversation_while_the_run_waits_prevents_inference |
| C4-39 | Run independent conversations concurrently | concurrency::independent_conversations_progress_while_another_infers |
| C4-40 | Serialize writers for one conversation | concurrency::writers_for_the_same_conversation_serialize |
| C4-41 | Retain capacity during physical work | abandonment::dropping_the_caller_retains_authority_until_the_worker_settles |
| C4-42 | Cancel before admission | history::a_pre_cancelled_run_performs_no_inference |
| C4-43 | Cancel during inference | concurrency::cancellation_during_inference_drops_the_provider_future |
| C4-44 | Cancel during tools and retain authority after abandonment | abandonment::dropping_the_caller_retains_authority_until_the_worker_settles; tools::the_tool_context_carries_the_run_cancellation |
| C4-45 | Drain shutdown and reject new work | abandonment::shutdown_waits_for_an_uncooperative_worker |
| C4-46 | Commit native user and assistant history | execution::one_text_turn_completes_and_persists |
| C4-47 | Preserve causal tool history | tools::a_tool_batch_executes_and_feeds_the_next_inference |
| C4-48 | Reject duplicate call identities | tools::duplicate_call_identifiers_never_execute_twice |
| C4-49 | Preserve committed partial batches | recovery::a_committed_result_is_preserved_and_only_the_rest_is_repaired |
| C4-50 | Keep history bounds explicit | limits::a_history_bound_stops_a_run_without_discarding_history |
| C4-51 | Keep authority scoped to the owner | North operations::heterogeneous_reads_use_the_public_daemon_registry; composed loop E2E |
| C4-52 | Isolate corrupted conversations | corruption::corrupt_history_does_not_block_or_modify_an_independent_conversation |
| C4-53 | Preserve non-text native parts and truncation | classification::terminal_reasons_preserve_native_parts_and_origin |
| C4-54 | Classify refusal, filter and cancellation | classification::terminal_reasons_preserve_native_parts_and_origin |
| C4-55 | Reject missing or inconsistent finish information | history::a_response_without_a_terminal_reason_fails_without_fabrication; classification::invalid_tool_finish_combinations_never_execute_an_effect |
| C4-56 | Discover once per run | composition::aliases_preserve_provenance_and_discovery_occurs_once_per_run |
| C4-57 | Execute through the complete composed stack | composed loop E2E |
| C4-58 | Restart daemon and continue persisted conversation | composed loop E2E |
| C4-59 | Restore operational and security guarantees | confined_reads::confined_reads_pin_the_root_reject_aliases_and_revoke; North runtime settlement test |
| C4-60 | Retire legacy host without losing guarantees | confined-files test; abandonment test; North operation audit; composed loop E2E |

## Final corrective evidence

The original numbering qualification above still applies. The corrective
findings have their own identifiers and do not reconstruct missing wording.
See [the corrective audit](c4-north-audit.md) for ownership, source paths,
test names, North commits and limitations.

| Finding | Verification |
| --- | --- |
| C4-L01–L03 | North continuity evidence tests, conversation evidence persistence test and composed daemon restart. |
| C4-L04 | North registration and runtime settlement tests, plus the composed RAEP loop. |
| C4-L05 | Deterministic disclosure barrier and existing pre-settlement revocation test. |
| C4-L06 | Targeted Clippy, formatting and architecture checks. |
| C4-L07 | Linux native Read confinement fixture and workspace dependency checks. |
| C.4 regressions | Existing abandonment, concurrency, recovery, persistence fault, history and composed-host tests remain in the hosted gate. |
| Dependency cohort | Architecture checks enforce a single identity for shared North, Norte and RAEP crates. |
| Hosted CI and Git | Exact candidate heads and run links are recorded in the two PR descriptions. Integration requires Jean's authorization. |
