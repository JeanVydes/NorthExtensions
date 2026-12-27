# NorthExtensions

Official, opt-in extensions built outside the [North](https://github.com/JeanVydes/North) workspace. Official provenance grants no additional authority. North does not depend on this repository, and its default daemon activates no extensions.

The [Agent Loop](docs/agent-loop.md) is an optional native extension that
composes Agents, Conversations, Tools and the host-owned North inference
service. It contributes its own RAEP operation through the generic host
operation capability and owns no provider, endpoint, wire, credential or
runtime supervisor. The production workspace does not choose providers,
endpoints, wires, or credentials. This repository does not add a plugin
loader, ABI, package distribution, or built-in agent loop to North.

[Filesystem](docs/filesystem.md) contributes native Norte Read, Write, Edit and Search under host OS permissions without sandbox isolation.

See [architecture](ARCHITECTURE.md) and [contributing](CONTRIBUTING.md). Neither a synthetic test nor a CI run establishes live provider success; live evidence belongs to the exact tested revision.

The workspace provides [Conversations](docs/conversations.md) through
`north-conversations-jsonl`: a transactional JSONL backend for the standard
Conversations domain owned by North, with snapshots, fork/revert, corruption
isolation, and a native extension package that publishes the standard storage
service. It executes no agents or inferences. The standard Agents, Tools and
Conversations contracts come from North itself; [Agents](docs/agents.md) are
configured through North's `[agents] directory` and resolved by North against
each consumer's authorized model catalog and tool snapshot, without a second
agent implementation in this workspace.

Stable public client contracts for the official extension operations live as
`contract` / `wire_contract` modules directly inside their owning crates (no
separate `*-contract` crates); see [contracts](docs/contracts.md). A reproducible
official composition and start-up recipe is in [production](docs/production.md).

See the [first live evidence and reproduction](docs/first-vertical.md).

Tool providers remain independent extensions. The published `norte-tools`
crate has a transitive dependency on the SDK's generic HTTP support on
native targets; the production workspace does not select or instantiate an
HTTP transport or a provider driver.
