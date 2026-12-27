# Agents

Agents is an optional native NorthExtensions package that publishes typed
agent *definitions*. It is not a runtime: it performs no inference, executes no
tool, owns no conversation, history or execution, and never supervises work.

An agent is a declarative behavior definition:

- identity, name and optional description;
- effective instructions;
- an optional model selection;
- complete `GenerationParams` and `ReasoningRequest` values from the Norte
  SDK;
- a native `ToolSelection` from `north-tools`.

An agent is not a `Message`, a model, a session, an execution, a provider or a
reply. There is no `AgentReply`, `AgentMessage`, `AgentSession`, `AgentRuntime`
or `AgentModel`; the remaining concepts belong to the North runtime, the Norte
SDK and the future agent loop.

## Installation

Agents is installed as a Git-based native extension in a North composition,
like every other package in this workspace. North assigns each extension a
persistent directory; the installation alias is only a local configuration
name and never changes that directory or the canonical
`north.agents` identity.

The extension manifest provides one service:

```toml
[extension]
id = "north.agents"
name = "Agents"
version = "0.1.0"
description = "Agent definitions and consumer-scoped resolution"

[compatibility]
extension_api = "0.1.0"

[provides."north.agents.registry"]
version = "0.1.0"
```

It declares no required service. Agents can initialize with no model
installed and no tool available.

## Assigned directory

North owns the root. Agents reads only `context.directory().root()`:

```text
<north-config>.extensions/
└── plugins/
    └── north.agents/
        ├── config.toml
        ├── agents/
        │   ├── build.toml
        │   └── review.toml
        └── prompts/
            ├── build.md
            └── review.md
```

No `HOME`, `XDG_CONFIG_HOME`, working directory or hard-coded global path is
consulted.

## Plugin configuration

`config.toml` admits exactly one optional field:

```toml
default = "build"
```

The default must name an existing definition. Absence of `config.toml`, or of
the `agents/` directory, is a valid empty registry. If `agents/` exists, its
definitions are read even without `config.toml`.

## Agent definition

Each `agents/*.toml` file holds exactly one definition:

```toml
id = "build"
name = "Build"
description = "Implements and verifies software changes."

[instructions]
file = "prompts/build.md"

[model]
provider = "deepseek"
model = "deepseek-reasoner"

[generation]
max_output_tokens = 16384

[reasoning]
mode = "automatic"

[tools]
include = [
    { extension = "north.filesystem" },
    { extension = "north.shell" },
]
exclude = [
    { extension = "north.filesystem", tool = "delete" },
]
aliases = [
    { extension = "north.shell", tool = "execute", name = "bash" },
]
```

Provider, extension and model names in examples are operator configuration,
not built-ins. `id` is the identity: renaming `build.toml` to `coding.toml`
while keeping `id = "build"` changes nothing. Two files with the same id are an
error even when their contents are identical; definitions are never merged.
There is no inheritance, include, profile or automatic combination.

### Identity

`AgentId` is 1–128 bytes of ASCII lowercase letters, digits, `-`, `_` and `.`,
starting with a lowercase letter or digit. Identities are never generated and
never normalized. `AgentName` is bounded UTF-8 without control characters;
`AgentDescription` additionally permits line breaks and tabs. All values are
validated newtypes with private fields.

### Instructions

Instructions are either inline or a file:

```toml
[instructions]
text = """
You are a software engineering agent.
"""
```

```toml
[instructions]
file = "prompts/build.md"
```

Both fields together, an empty table or an unknown field is rejected. A file
path must be relative, name a file below an existing `prompts/` directory
(`prompts` alone is not a file), contain no empty, `.` or `..` components, no
symlinked component, and name a regular UTF-8 file within the size bound. Instructions are the effective text only: no variable expansion,
path interpolation, environment substitution, shell execution, template,
implicit concatenation or recursive inclusion. The exact bytes are preserved.

### Model

Three forms are possible:

```toml
[model]
binding = "private-model"
```

```toml
[model]
provider = "some-provider"
model = "some-model"
```

Omitted entirely, in which case the consumer's authorized default binding is
used. `provider` and `model` are independent identities: both may contain
slashes and are never concatenated or split. Mixing `binding` with either
native half, an empty table, a lone half or an invalid identity is rejected.

An explicit selection never falls back to another binding or to the default.
There is no fuzzy match, lowercasing, trimming or implicit alias. ICR is not
consulted: for Agents every installed binding is equivalent.

### Generation and reasoning

`[generation]` deserializes directly into the SDK `GenerationParams`. Every
field the SDK exposes is available: `temperature`, `top_p`, `top_k`, `min_p`,
`top_a`, `frequency_penalty`, `presence_penalty`, `repetition_penalty`,
`logit_bias`, `max_output_tokens`, `stop_sequences`, `seed`, `output_schema`,
`logprobs`, `tool_choice` and `disable_parallel_tool_use`.

```toml
[generation]
temperature = 0.2
top_p = 0.95
top_k = 40
max_output_tokens = 8192
stop_sequences = ["END"]
seed = 42
logprobs = 5
disable_parallel_tool_use = true

[generation.logit_bias]
"50256" = -100.0

[generation.output_schema]
type = "object"
```

Unset generation fields keep the SDK defaults; no temperature, output
allowance or reasoning value is invented. Every unknown field, including a
typo inside `[generation]`, invalidates the document.

`[reasoning]` deserializes into the SDK `ReasoningRequest` under a strict
boundary shape. Exactly one of these forms is valid:

```toml
[reasoning]
mode = "automatic"
```

```toml
[reasoning]
mode = "disabled"
```

```toml
[reasoning]
mode = "effort"
value = "high"   # minimal | low | medium | high | xhigh | max
```

```toml
[reasoning]
mode = "budget"
value = 8192
```

A `value` on `automatic` or `disabled`, a budget field on `effort`, an effort
field on `budget`, or any unknown field is rejected. No second reasoning enum
exists and no effort is downgraded.

`[generation.tool_choice]` uses the SDK representation:

```toml
[generation.tool_choice]
mode = "auto"    # auto | none | required
```

```toml
[generation.tool_choice]
mode = "tool"
tool = "bash"    # the visible name after aliases
```

A tool choice naming a tool that is not selected is rejected during
resolution. SDK capability checks happen during resolution, and an
incompatible request is rejected rather than downgraded.

### Tools

Selectors name an extension, a group or an exact tool:

```toml
[[tools.include]]
extension = "north.filesystem"

[[tools.include]]
extension = "north.filesystem"
group = "readonly"

[[tools.include]]
extension = "north.filesystem"
tool = "read"
```

`exclude` removes from the included set, and `aliases` rename selected tools:

```toml
[[tools.aliases]]
extension = "north.shell"
tool = "execute"
name = "bash"
```

Omitting `[tools]` means *no tools*, never all tools. An agent without tools is
valid. Selection, exclusion, alias, collision and availability rules belong to
`north-tools`; Agents reuses `ToolSnapshot::compose_resolved` and does not
reimplement them. Unknown tools or extensions are errors, never silently
dropped, and an empty catalog is never a fallback for a failed discovery.

## Resolution

Definitions are inert. Resolution is consumer-scoped:

```text
Definitions are inert. Resolution is consumer-scoped. Execution remains host-authorized.
```

A consumer passes its own authorized `ModelCatalog` and its own
`ToolSnapshot`:

```rust
let agent = definition.resolve(models.as_ref(), &snapshot)?;
```

Resolution validates the generation parameters, resolves the binding or the
authorized default, composes the tools, and validates the composition against
the binding's effective SDK capabilities with a minimal native `ModelRequest`.
It performs no I/O, no network request and no inference, and it executes no
tool. A `ResolvedAgent` is a snapshot of composition, not an authorization:
North still validates every inference made with its binding.

The same definition can resolve for one consumer and fail for another with
different grants. Agents never obtains a privileged catalog, never widens
grants and never acts as a proxy.

## Using the service

A consumer declares the registry:

```toml
[requires."north.agents.registry"]
version = "0.1.0"
cardinality = "exactly-one"
```

and receives it during initialization:

```rust
let agents = context.require::<AgentsContract>()?;
let definition = agents.get(&agent_id).ok_or(/* typed error */)?;
let agent = definition.resolve(models.as_ref(), &snapshot)?;
```

The future agent loop will build the real request:

```rust
let mut request = ModelRequest::new(
    agent.binding().model.clone(),
    messages,
);
request.reasoning = agent.definition().reasoning;
request.params = agent.definition().generation.clone();
request.tools = agent.tools().registry().specs();
```

The loop is not part of this cut.

## Contract-only use

`north-agents` is a standard North domain (in the North repository). The crate
has two modes:

```bash
cargo check -p north-agents --no-default-features --locked
```

keeps identities, definitions, instructions, the registry trait, the service
contract, resolved values, resolution and domain errors. The `native` feature
(default) adds TOML loading and the official extension lifecycle. North's
daemon loads this registry from `[agents] directory`; it is not an installed
extension in NorthExtensions.

## Lifecycle and limits

The extension loads configuration in a blocking task during `initialize`,
publishes the complete registry and never retains `ExtensionContext`.
`shutdown` drops its registry reference and is safe after partial
initialization. Configuration changes apply on restart; there is no hot
reload, watcher or worker.

Initial bounds: 64 KiB per `config.toml`, 64 KiB per definition, 256 KiB per
prompt (the single `Instructions::MAX_BYTES` source), 128 definitions, 256
examined `agents/` entries, 16 MiB aggregate reads, and 256 include selectors,
256 exclude selectors and 256 aliases per agent. Each read is limited to the
smaller of the file bound and the remaining aggregate budget, plus one byte
only to detect an excess; an oversized file is never read in full. Any invalid
file aborts the whole load: no partial registry is published.

Failures name the assigned-directory-relative file, with line and column for
TOML syntax errors. Control characters in paths are escaped. TOML contents,
instructions, schemas and private values are never printed.

Native extensions are trusted in-process Rust code. The path checks are not a
sandbox against a concurrent local attacker with access to the same tree.
