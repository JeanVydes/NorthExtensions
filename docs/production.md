# Productive composition

This document shows one static composition of the official extensions over
North's generated extension host. It is a configuration recipe, not bundled
provider credentials or a release. Substitute exact reviewed Git revisions and
operator-owned provider settings.

## 1. North daemon configuration (`north.toml`)

```toml
[daemon]
listen = "127.0.0.1:8080"
principal = "your-owner"
scope = "local"

[daemon.text]
binding = "primary"

# Optional durable local store + RAEP PersistentJournal (defaults to <path>/raep-journal).
# Omit [storage] for volatile in-memory mode.
[storage]
backend = "persistent-memory"
path = "/absolute/private/dir/north-state"

# Optional explicit generation rotation policy (defaults apply on generation-supporting stores).
[generation]
max_admissions_per_session_generation = 256
max_sessionless_admissions_per_generation = 256
max_closed_sessions_per_generation = 64

[agents]
directory = "/absolute/path/to/agents"

[supervisor]
parallelism = 4
recovery_bound = 16

[inference]
default_binding = "primary"

[provider]
registry = { path = "/path/to/icr/registry", digest = "<64 lowercase hex>" }
activation_limit = 8

[provider.deployments.upstream]
service = "https://api.openai.com/v1"
authority = "local"
authentication = { scheme = "bearer" }
credential_env = "OPENAI_API_KEY"

[provider.bindings.primary]
deployment = "upstream"
declared = { provider = "your-provider", wire = "openai.chat", model = "your-model", route = "v1/chat/completions", capabilities = { modalities = { input = { text = {} }, output = ["text"] }, tool_kinds = ["function"], features = ["prompt_cache_key"] } }

[extension_grants."north.agent-loop"]
bindings = ["primary"]

[extension_grants."north.compaction"]
bindings = ["primary"]

[extensions.conversations]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<EXACT_40_CHARACTER_NORTHEXTENSIONS_REV>"
package = "north-conversations-jsonl"

[extensions.filesystem]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<EXACT_40_CHARACTER_NORTHEXTENSIONS_REV>"
package = "north-filesystem"

[extensions.shell]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<EXACT_40_CHARACTER_NORTHEXTENSIONS_REV>"
package = "north-shell"

[extensions.compaction]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<EXACT_40_CHARACTER_NORTHEXTENSIONS_REV>"
package = "north-compaction"

[extensions.agent-loop]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<EXACT_40_CHARACTER_NORTHEXTENSIONS_REV>"
package = "north-agent-loop"
```

The bearer credential never lives in this file: set
`NORTH_DAEMON_TOKEN` (32–256 visible ASCII bytes) in the daemon environment.
For a local `file://` Git source, use the checked-out repository path.

## 2. Extension directories

North assigns each extension its directory under
`<north.toml>.extensions/plugins/<canonical-identity>/`.
The standard Agents registry is a North domain, not an installed extension:
it is loaded from the `[agents] directory` declared above:

- `config.toml`:
  ```toml
  default = "developer"
  ```
- `agents/developer.toml`:
  ```toml
  id = "developer"
  name = "Developer"
  description = "Software engineering agent."
  [instructions]
  text = "Inspect, change and verify the repository using the provided tools."
  [[tools.include]]
  extension = "north.filesystem"
  [[tools.include]]
  extension = "north.shell"
  ```

Installed extension directories under `<north.toml>.extensions/plugins/`:
- `north.filesystem/config.toml`:
  ```toml
  search_root = "/absolute/path/to/repository"
  ```
- `north.shell/config.toml`:
  ```toml
  [pty]
  enabled = true
  ```
- `north.agent-loop/config.toml`:
  ```toml
  [authority]
  interactive_extensions = []

  [[authority.external_inputs]]
  extension = "north.shell"
  all_conversations = true
  ```
- `north.compaction/config.toml`:
  ```toml
  [compaction]
  enabled = true
  strategy = "boundary"
  keep_recent_messages = 2

  [compaction.budget]
  host_context_ceiling = 65536

  [compaction.authority]
  allow_all_conversations = true
  allow_global_status = true
  ```

Conversation storage (`north.conversations/config.toml`) is initialized with
typed defaults and may be customized with `[storage]` keys documented in
[conversations](conversations.md). `north-conversations-jsonl` is the optional
physical backend for the standard Conversations domain owned by North. Direct
`north prompt`/`Submit` uses a service session; Agent Loop execution uses an
agent session and the explicit `north.agent-loop.execute` operation. The agent
loop limits and shell/compaction budgets are documented in
[agent-loop](agent-loop.md), [shell](shell.md) and
[compaction](compaction.md).

## 3. Sync and start

```bash
export NORTH_DAEMON_TOKEN='<32-256 visible ASCII characters>'
export OPENAI_API_KEY='<operator credential>'

# Build one generated host for the exact North revision and extension revisions.
northd extensions sync --config /path/to/north.toml --north-rev <EXACT_NORTH_REV>

northd extensions list --config /path/to/north.toml
northd extensions graph --config /path/to/north.toml

# Foreground daemon (reads the same TOML; never fetches or compiles on startup).
north service run --config /path/to/north.toml
```

The daemon prints `northd: ready http://127.0.0.1:8080` only after the composed
extensions and RAEP carrier are ready. With no enabled `[extensions]` the stock
daemon activates nothing.

## 4. Generic CLI usage

```bash
export NORTH_DAEMON_TOKEN='<same bearer>'
ENDPOINT=http://127.0.0.1:8080

# Discovery is the source of exact operation names, versions and JSON schemas.
north discover --endpoint "$ENDPOINT" --token-env NORTH_DAEMON_TOKEN

# Generic invocation of any discovered operation (here the conversation
# creation operation provided by north-conversations).
north invoke --endpoint "$ENDPOINT" --token-env NORTH_DAEMON_TOKEN \
  north.conversations.create 0.1.0 '{"name":"development"}'

# A long-running operation may be followed by RAEP events (for asynchronous
# operations): north invoke --follow ... prints one JSON event envelope per line.
# Existing RAEP sessions can be reattached explicitly:
north events --endpoint "$ENDPOINT" --token-env NORTH_DAEMON_TOKEN \
  --session <RAEP_SESSION_ID> --after <STREAM_ID>:<SEQUENCE>

north cancel --endpoint "$ENDPOINT" --token-env NORTH_DAEMON_TOKEN \
  --session <RAEP_SESSION_ID> --execution <EXECUTION_ID>
```

The generic CLI knows no extension operation names, versions, actions or DTOs;
`north discover` exposes them. `--print-session` prints the created or
reattached binding to stderr and `--keep-session` leaves a newly created
session open so a later command can reattach.

## 5. Verified ecosystem revisions (Block 5 alignment)

| Repository | Revision |
| --- | --- |
| Norte | `95bfe9b5372b59f4d1dd6dadec898fbe987f56bd` |
| ICR | `76ddc5d3b00b5104485d37567eaef8adf52c8ae5` |
| RAEP | `431789e63a08ce81c03c59f4d57a1fb0addc1c8f` |
| North | `911938e641e843dc46281875d5d3ea136af9aaf5` |

End-to-end verification in `scripts/c10_dogfood/run.py` uses a deterministic
local provider fixture rather than a live billed upstream API.
