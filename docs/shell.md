# Shell

`north.shell` is an optional native extension that runs shell commands as
supervised jobs over Norte SDK's `ShellTool::start` / `ShellHandle`.

**There is no sandbox.** Commands run under the host operating system's
permissions. Only enable `north.shell` for trusted workloads.

## Contracts

Provides:
- `north.tools.provider` `1.0.0` (group `shell`):
  - `shell` — uses the native flat `norte_tools::ShellRequest` schema (including
    `detach: bool`). Every invocation creates a job with a stable `JobId`.
    Foreground jobs (`detach: false`) may also be hot-detached while running
    via `ToolContext::detach` or `manage_jobs`/`north.shell.jobs` (`detach`).
  - `manage_jobs` — typed control actions (`status`, `output`, `wait`,
    `detach`, `cancel`, `list`) scoped to the caller's opaque
    `norte_core::CorrelationId` when supplied.
- `north.tools.notifications` `0.1.0` — publishes one completion notification
  per job that was started detached or hot-detached, correlated via the opaque
  `norte_core::CorrelationId` supplied on `ToolContext`. The Agent Loop
  discovers providers via `require_all_with_origin` and enforces
  `[authority]` (`external_inputs`) before admitting notifications with
  `MessageProvenance::Extension("north.shell")`, `DeliveryPolicy::Steer`, and
  `WakePolicy::WakeIfIdle`.

Requires:
- `north.operations.contribute` `0.1.0` (host-provided) to expose the remote
  RAEP operation `north.shell.jobs` `0.2.0` (`status`, `output`, `wait`,
  `detach`, `cancel`, `list`) on `ResourceRef::Server` for the single-principal
  daemon host.

`north.shell` has no dependency on `north-agent-loop`, `north-conversations`,
or `north-filesystem`, avoiding extension initialization cycles.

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
```

## Limitations

- No PTY or interactive terminal emulation; stdin is provided upfront via
  `ShellRequest`.
- No durable survival across daemon restarts or crashes.
- On `Extension::shutdown()`, all active jobs (foreground and detached) are
  cancelled, their process groups terminated, and all helper tasks drained.
