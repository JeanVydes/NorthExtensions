# NorthExtensions

Official, opt-in extensions built outside the [North](https://github.com/JeanVydes/North) workspace. Official provenance grants no additional authority. North does not depend on this repository, and its default daemon activates no extensions.

The first vertical combines an externally owned Rust agent loop, one integer multiplication tool, and an explicitly composed North host. The goal is a task issued through the North CLI over RAEP, an authorized tool call in a SubQ Savant response, and a completion after submitting the tool result with the original binding's native Norte SDK continuity. This repository does not add a plugin loader, ABI, package distribution, or built-in agent loop to North.

See [architecture](ARCHITECTURE.md) and [contributing](CONTRIBUTING.md). Neither a synthetic test nor a CI run establishes live provider success; live evidence belongs to the exact tested revision.

See the [first live evidence and reproduction](docs/first-vertical.md).

The same loop also supports an opt-in Linux profile for [bounded local
reading](docs/native-tools.md) through the Git-pinned Norte SDK. No filesystem
tool is enabled by default.
