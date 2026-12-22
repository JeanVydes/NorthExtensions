# Context Management, Prefix Caching, and Compaction (`north-compaction`)

Official optional extension providing longitudinal context budgeting and
compaction for `north-agent-loop`, integrated with deterministic prefix caching
and continuity bounds across `Norte`, `North`, `north-conversations`,
`north-agents`, and `north-agent-loop`.

## Architecture and Ownership

- **`north-agents`**: provides immutable, deterministic `Instructions::append`
  composition without mutating the base instructions or introducing a separate
  context registry crate.
- **`north-agent-loop` (projection + neutral contract)**:
  - Projects deterministic native `ModelRequest`s: keeps `CacheClass::Critical`
    (plus privileged instruction and tool-paired messages) in committed order
    ahead of trailing `CacheClass::Ephemeral` messages while remapping
    `MessageProof.index`; emits `cache_boundaries` only when the binding
    authorizes `CacheMechanism::Explicit` (honoring `max_cache_breakpoints`);
    emits neutral `cache_key` (`north:conv:<id>`) only when the binding
    declares `Feature::PromptCacheKey`; records a prompt-free SHA-256
    `prefix_digest` per attempt on `InferenceAttemptRecord`.
  - Defines `ContextManagerContract` (`north.agent-loop.context-manager`,
    `0.1.0`) outside the `native` feature, resolving it optionally
    (`cardinality = "zero-or-one"`). Enforces hard input and `ContinuityLimits`
    bounds, strips continuity recursively (including nested `Part::ToolResult`
    parts) across compaction boundaries, atomically commits
    `TransitionConversation`, and drains unaccounted compaction usage
    (`take_unaccounted_usage`) into `ExecutionUsage::compaction_total` and
    `ExecutionUsage::total`.
- **`north-conversations`**: sole owner of canonical segment storage,
  `ConversationSnapshot.record_count`, `max_segment_records()`, single-pass
  `find_item(...)`, and a bounded (`4096`-entry) `ClosedSegmentCache` keyed by
  `(SegmentId, len, modified)` that speeds up longitudinal multi-segment reads
  and historical `ItemId` reconciliation past 64+ segments while validating every
  chain link and clearing on delete or reopen.
- **`north-compaction`**: single official extension implementing boundary,
  background seamless (`prepare_at = 0.70`, `apply_at = 0.90`, zero-thrashing
  reuse, live-suffix post-transition budget re-check), and manual compaction
  through one shared pipeline (`CompactionEngine`), plus generic RAEP
  operations (`north.compaction.compact` and `north.compaction.status`)
  registered through `north-operation-api`. No circular Cargo or
  `extension.toml` dependency exists with `north-agent-loop`.

## Legacy Reuse vs Rejection (`NorteCode` Reference)

- **Reused semantically**: prefer authoritative provider `Usage` over heuristic
  byte estimates; preserve `System`/`Developer` policy messages in order;
  never split `ToolCall`/`ToolResult`; preserve original history on failure or
  cancel; account compaction inference usage separately and in total; guard
  against immediate re-compaction.
- **Rejected**: magic `COMPACTION_SAFE_POINT` abort errors; scratch
  `InMemoryStore` session swapping without `ContentRevision` CAS; spoofing
  summaries as `MessageProvenance::User`; `serde_json::len / 4` as a universal
  exact token count; hardcoded `todo`/UI/approval side effects inside compaction.

## TOML Configuration

```toml
[compaction]
enabled = true
strategy = "background" # or "boundary"
keep_recent_messages = 4
# model_binding = "compact-fast"

[compaction.background]
prepare_at = 0.70
apply_at = 0.90
fallback = "boundary" # or "fail" | "defer"

[compaction.boundary]
trigger_at = 0.90

[compaction.budget]
# host_context_ceiling = 128000
default_output_reserve = 4096
conservative_bytes_per_token = 2
per_message_overhead_tokens = 16
multimodal_part_tokens = 1024
max_summary_ratio_bps = 9000

[compaction.limits]
max_concurrent_preparations = 2
max_preparations_per_conversation = 1
max_retained_candidates = 64
max_retained_bytes = 16777216
max_summary_bytes = 262144
max_input_bytes = 2097152
preparation_timeout_ms = 120000
max_attempts = 2
retry_cooldown_ms = 30000
```

Unknown fields, non-finite ratios, `prepare_at >= apply_at`, headroom `< 0.05`,
incoherent resource limits, and zero timeouts/budgets are rejected.

## Known Upstream Limitations

- **Single-principal session scoping**: in North's current single-principal
  daemon, `ResourceRef::Session` identifies a client attachment rather than a
  per-conversation tenant claim. `north.compaction.{compact,status}` therefore
  enforce fail-closed `[compaction.authority]` grants (`allow_all_conversations`,
  `conversations`, `allow_global_status`) and `ContextManagerContract` is bound
  via `publish_scoped` (default: `north.agent-loop` only).
- **Exact pre-inference token counting**: `Norte` implements `TokenCounter` for
  four providers, but `North`'s `InferenceService` does not yet expose
  `count_input_tokens`. Until it does, `north-compaction` labels prior-turn
  usage as `BudgetMeasurement::Observed` (adding conservative delta estimates
  for messages appended after `last_usage_message_count`), unobserved content
  as `BudgetMeasurement::ConservativeEstimate` (configurable divisor, default
  `2` UTF-8 bytes/token), and missing windows as
  `BudgetMeasurement::UnknownCapacity`.
- **No durable candidate persistence**: prepared in-memory candidates do not
  survive daemon restarts (`DurableRecovery` is out of scope for C.9).
- **Empty marker services for contributed operations**: `North` requires
  contributed RAEP operations in `[provides]` and an in-process service for
  every `[provides]` entry, so `north.compaction.{compact,status}` publish `()`
  markers alongside `OperationContract` contributions.
- **Live billable provider cache-hit benchmark (`H28`)**: deterministic 5-wire
  prefix verification and real composed-daemon HTTP wire capture run in CI
  without billable API keys; executing `Norte/benchmarks/cache-hit` against
  live provider endpoints requires explicit owner budget and authorization.
