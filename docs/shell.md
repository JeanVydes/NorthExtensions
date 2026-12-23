# Shell

`north.shell` is an optional native extension that runs shell commands as
supervised jobs over Norte SDK's `ShellTool::start` / `ShellHandle`.

**There is no sandbox.** Commands run under the host operating system's
permissions. Only enable `north.shell` for trusted workloads.

## Contracts

The stable wire DTOs, exact operation names/versions and schema helpers live in
`north-shell-contract`, which does not link the shell implementation or Norte
SDK tool code. See [contracts](contracts.md).

Provides:
- `north.tools.provider` `1.0.0` (group `shell`):
  - `shell` — uses the native flat `norte_tools::ShellRequest` schema (including
    `detach: bool` and opt-in `mode: "pipes" | "pty"`). Every invocation creates
    a job with a stable `JobId`. Foreground jobs (`detach: false`) may also be
    hot-detached while running via `ToolContext::detach` or
    `manage_jobs`/`north.shell.jobs` (`detach`).
  - `manage_jobs` — typed control actions (`status`, `output`, `read`,
    `wait_output`, `write`, `send_key`, `interrupt`, `resize`, `wait`, `detach`,
    `cancel`, `list`) scoped to the caller's opaque `norte_core::CorrelationId`
    when supplied. Cancelling an in-flight `wait` or `wait_output` stops only
    the waiter and never cancels the observed job. Interactive write payloads are
    never logged.
- `north.tools.notifications` `0.1.0` — publishes one completion notification
  per job that was started detached or hot-detached, correlated via the opaque
  `norte_core::CorrelationId` supplied on `ToolContext`. The Agent Loop
  discovers providers via `require_all_with_origin`, preserves the originating
  `AgentId` (re-authorized on execution), and enforces `[authority]`
  (`external_inputs`) before admitting notifications with
  `MessageProvenance::Extension("north.shell")`, `DeliveryPolicy::Steer`, and
  `WakePolicy::WakeIfIdle`.

Requires:
- `north.operations.contribute` `0.1.0` (host-provided) to expose two RAEP
  operations on `ResourceRef::Session` for the single-principal daemon host
  (RAEP `5c42b87a` binds all `Request::Invoke` operations to a session
  attachment):
  - `north.shell.query` `0.1.0` (`SideEffect::ReadOnly`, registered via
    `register_read_only`) for `status`, `output`, `read`, and `list` without
    consuming supervisor admission slots.
  - `north.shell.jobs` `0.1.0` (`SideEffect::Mutating`, registered via
    `register_supervised`, `Idempotency::RequestId`) for `wait_output`, `write`,
    `send_key`, `interrupt`, `resize`, `wait`, `detach`, and `cancel`.

`north.shell` has no dependency on `north-agent-loop`, `north-conversations`,
or `north-filesystem`, avoiding extension initialization cycles.

## Supervision Boundary

`north-runtime::Supervisor` owns admission, lifecycle, and settlement of RAEP
operations (`north.shell.jobs`), while `north-shell::JobRegistry` owns the
physical `ShellHandle`s and helper tasks started by the local `shell` tool.
`north-shell` does not import `Supervisor`, fabricate RAEP invocations for tool
calls, or leak shell semantics into North core. Both boundaries drain
deterministically on `Extension::shutdown()` in reverse dependency order.

## Notification Delivery Semantics

Notifications use bounded in-memory queues with retry reconciliation against
retained terminal `JobState::Finished` records:

- On subscriber `Full` backpressure, the job ID is retained in a bounded
  per-subscriber pending list (capped by `max_retained_results`) and retried
  by a supervised pump using the same stable `JobId`-derived deduplication ID.
- The Agent Loop retries transient admission backpressure (`Capacity` /
  `PendingQueueFull`) up to a bounded attempt count with backoff, re-checking
  `[authority]` on each attempt.
- If a job is evicted before delivery, a pending list overflows, or consumer
  retries are exhausted, delivery is counted explicitly in `dropped_count()`
  rather than dropped silently.
- Active or retained correlations reported by `is_correlation_active()` are
  skipped during correlation-map LRU eviction.
- Delivery is **not** durable across daemon restarts or crashes.

## Configuration

Optional `<extension-directory>/config.toml` (regular file `<= 64 KiB`,
unknown fields rejected). Execution and output bounds map directly onto
`norte_tools::ShellLimits`:

```toml
[execution]
default_timeout_ms = 120000
max_timeout_ms = 600000
allow_indefinite = true
termination_grace_ms = 2000
drain_timeout_ms = 2000

[output]
max_capture_bytes = 1048576
max_model_bytes = 32768
tail_bytes = 65536

[jobs]
max_concurrent_processes = 8
max_retained_results = 256
retention_seconds = 3600
max_retained_output_bytes = 8388608
background_enabled = true
notify_on_completion = true

[pty]
enabled = false
default_rows = 24
default_cols = 80
max_rows = 200
max_cols = 400
max_scrollback = 1000
max_write_bytes = 65536
max_pending_write_bytes = 262144
max_read_chunk_bytes = 65536
```

Interactive PTY mode is **disabled by default** (`pty.enabled = false`) and
fails explicitly rather than silently falling back to pipes. Output streams
pass through Norte SDK's `Redactor` before entering `Captured`, `CursorRing`,
`vt100::Parser`, or `ToolProgress`.

## Limitations

- Interactive PTY mode is Unix-only (`norte-tools::shell` returns explicit
  `ShellCode::Unsupported` on non-Unix targets).
- Interactive PTY control operations (`write`, `send_key`, `interrupt`,
  `resize`) acknowledge **acceptance into the bounded ordered queue** (`Control`),
  not completion of the OS write/resize if the process exits before draining.
- `ShellProjection::Raw` serializes bytes as a JSON array (up to 4x expansion),
  so `norte-tools` caps raw reads at `max_bytes / 4` (0 when `max_bytes == 0`,
  never advancing the cursor). `Screen` truncates on a UTF-8 boundary with
  `truncated: true`. Finished PTY jobs freeze the visible grid and drop `vt100`
  scrollback memory; `retained_bytes()` conservatively accounts for scrollback
  while running.
- On Linux, cancelling a PTY job sweeps all processes in the controlling POSIX
  session (`SID == leader_pid`) before reaping the leader zombie, handling
  interactive job-control process groups. Non-Linux Unix relies on
  `GroupTerminator` + PTY master close (`SIGHUP`).
- Standard POSIX PGID-reuse caveat applies after `wait()` (documented in
  `norte-tools`).
- No durable survival across daemon restarts or crashes.
- `north.shell.query` uses `register_read_only` and consumes zero
  `north-runtime::Supervisor` / `Memory::admit()` execution slots; however,
  `RAEP` `5c42b87a` still retains one `OperationReceipt` per `Request::Invoke`
  (regardless of `SideEffect::ReadOnly`), bounded by `north-daemon`'s
  `receipts_per_session = 128` (`wire.rs:48`). Polling past 128 calls requires
  opening a new session attachment.
- **Upstream `RAEP` `5c42b87a` scope limitation (C8-R16):** `raep-server`'s
  `dispatch_bound` rejects `Request::Invoke` targeting `ResourceRef::Server`,
  so `north.shell.query` and `north.shell.jobs` are currently bound to
  `ResourceRef::Session` while controlling daemon-owned jobs across sessions
  in the single-principal host. Multi-client deployments require resolving
  server-scoped `Request::Invoke` in `RAEP` before granting independent
  principals access to `north.shell.*`.
- **Upstream `North` manifest validation limitation (C8-R19):**
  `north-daemon/src/service/operations.rs:176-184` requires contributed
  operations to appear in `[provides]`, while
  `north-extension-host/src/registry_lifecycle.rs:135-146` requires every
  `[provides]` entry to publish an in-process service. Consequently
  `north-shell` currently publishes empty `ShellQueryContract` /
  `ShellJobsContract` markers until `North` separates operation declarations
  from in-process service contracts.
- On `Extension::shutdown()`, all active jobs (foreground and detached) are
  cancelled, their process groups terminated, and all helper tasks drained.
