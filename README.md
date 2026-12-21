# NorthExtensions

Official, opt-in extensions built outside the [North](https://github.com/JeanVydes/North) workspace. Official provenance grants no additional authority. North does not depend on this repository, and its default daemon activates no extensions.

The agent loop and RAEP adapter are libraries. An external host resolves an
SDK inference binding and explicitly injects it before registration. The
production workspace does not choose providers, endpoints, wires, or
credentials. The first vertical's real Savant connector belongs to the
separate [integration fixture](fixtures/savant). This repository does not
add a plugin loader, ABI, package distribution, or built-in agent loop to
North.

See [architecture](ARCHITECTURE.md) and [contributing](CONTRIBUTING.md). Neither a synthetic test nor a CI run establishes live provider success; live evidence belongs to the exact tested revision.

The workspace also provides [Conversations](docs/conversations.md): independent,
transactional JSONL conversation storage behind a public trait, with snapshots,
fork/revert, corruption isolation, and a native extension package that
publishes the storage contract to other extensions. It executes no agents or
inferences.

The workspace also provides [Agents](docs/agents.md): declarative agent
definitions loaded from the directory North assigns to the extension, a typed
registry contract, and consumer-scoped resolution against each consumer's own
authorized model catalog and tool snapshot. It performs no inference and
executes no tool.

See the [first live evidence and reproduction](docs/first-vertical.md).

The same loop also supports an opt-in Linux profile for [bounded local
reading](docs/native-tools.md) through the published Norte SDK. No filesystem
tool is enabled by default. The published `norte-tools` crate has a
transitive dependency on the SDK's generic HTTP support on native targets.
The production workspace does not select or instantiate an HTTP transport
or a provider driver.
