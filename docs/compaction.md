# Context Management and Compaction (`north-compaction`)

Official optional extension providing longitudinal context budgeting and
compaction for `north-agent-loop` without modifying North core, RAEP, Norte SDK,
or ICR.

## Architecture and Ownership

- **`north-agent-loop` (neutral contract only)**: defines
  `ContextManagerContract` (`north.agent-loop.context-manager`, `0.1.0`) outside
  the `native` feature, mirroring `north-tools::ToolNotificationContract`.
  Resolves it optionally (`cardinality = "zero-or-one"`). The loop retains
  exclusive ownership of `ConversationWriter`, invokes `prepare(...)` only at
  safe turn boundaries (zero open tool calls), validates all invariants under
  the held writer, strips continuity proofs/tokens from both replacement and
  surviving suffix messages when preceding history changes, atomically commits
  `TransitionConversation`, recomputes reserved `CallId`s, and folds
  `compaction_usage` into both `ExecutionUsage::compaction_total` and
  `ExecutionUsage::total`.
- **`north-conversations`**: remains sole owner of canonical segment storage,
  atomic `TransitionConversation` commits, and predecessor chain metadata.
  `north-agent-loop`'s historical `InputId`/`ItemId` lookup walks
  `metadata.previous` up to a bounded depth (`64`), failing closed if the chain
  exceeds the traversal bound so pre-compaction inputs are never silently
  re-executed.
- **`north-compaction`**: single official extension implementing boundary,
  background seamless, and manual compaction through one shared pipeline
  (`CompactionEngine`), plus generic RAEP operations
  (`north.compaction.compact` and `north.compaction.status`) registered through
  `north-operation-api`. No circular Cargo or `extension.toml` dependency exists
  with `north-agent-loop`.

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
- **Segment record headroom**: `north-conversations` `ConversationSnapshot`
  does not yet expose `record_count`, so `available_segment_records` is checked
  whenever supplied (`< 2` fails fast) and left `None` when the store does not
  report it.
- **Longitudinal segment lookup bound**: `service/historical.rs` walks up to
  `64` predecessor segments and fails closed (`OutcomeUnknown`) past that depth
  or on missing mid-chain metadata.
- **Exact pre-inference token counting**: `Norte` implements `TokenCounter` for
  four providers, but `North`'s `InferenceService` does not yet expose
  `count_input_tokens`. Until it does, `north-compaction` labels prior-turn
  usage as `BudgetMeasurement::Observed`, unobserved/new content as
  `BudgetMeasurement::ConservativeEstimate` (configurable divisor, default `2`
  UTF-8 bytes/token), and missing windows as `BudgetMeasurement::UnknownCapacity`.
- **Separate `max_input_tokens`**: `ICR` and `Norte` `GenerationCapabilities`
  currently expose `max_context` and `max_output` only; effective input budget
  is computed as `min(max_context, host_context_ceiling) - reserved_output -
  reserved_reasoning`.
- **No durable candidate persistence**: prepared in-memory candidates do not
  survive daemon restarts (`DurableRecovery` is out of scope for C.9).
- **Empty marker services for contributed operations**: `North` requires
  contributed RAEP operations in `[provides]` and an in-process service for
  every `[provides]` entry, so `north.compaction.{compact,status}` publish `()`
  markers alongside `OperationContract` contributions.
