# Filesystem

The optional `north.filesystem` extension publishes one `north.tools.provider`
1.0.0 service. North supplies its origin. The `filesystem` group contains
`read`, `write`, `edit` and `search`. Each contribution is a native Norte SDK
declaration. All four share one `Arc<dyn FileSystem>` containing the SDK's
`LocalFileSystem`. No other extension needs to link this package.

## Installation

Add this table to the daemon's `north.toml`. Substitute the full Git commit
that contains the package, using the same revision as the other installed
NorthExtensions packages. Synchronize extensions and restart the daemon.

```toml
[extensions.filesystem]
git = "https://github.com/JeanVydes/NorthExtensions"
rev = "<full NorthExtensions revision>"
package = "north-filesystem"
```

The optional `config.toml` in the directory North assigns to
`north.filesystem` accepts one field. For example, to search the daemon's
working directory, use the default explicitly.

```toml
search_root = "."
```

The root must be an existing directory. Relative paths use the host process
working directory. A missing configuration file selects the same default.
Invalid TOML, unknown keys, non-file configuration entries and files over
64 KiB fail initialization. All tool limits are SDK defaults.

**There is no sandbox.** The root selects where Search enumerates files.
Read, Write and Edit can access paths outside it under the host's operating
system permissions. Only enable these tools for trusted workloads. The SDK
owns file access, traversal, error handling and blocking I/O. Cancellation
does not undo a write or stop an active system call.

## Selection

For a host with Agents, Conversations, Agent Loop and a model binding already
configured, put this definition in the Agents directory at
`agents/shared.toml`. Set `default = "shared"` in the Agents `config.toml`.

```toml
id = "shared"
name = "Shared"
[instructions]
text = "Update the file and find it."
[[tools.include]]
extension = "north.filesystem"
group = "filesystem"
```

To expose only Read, replace `group = "filesystem"` with `tool = "read"`.
Alternatively, append these tables to the group example to exclude Write
and expose Read as Inspect while preserving the original identity.

```toml
[[tools.exclude]]
extension = "north.filesystem"
tool = "write"
[[tools.aliases]]
extension = "north.filesystem"
tool = "read"
name = "inspect"
```

Remove the selectors and the installation table, synchronize and restart to
disable the contributions. Agent Loop discovers providers generically and
continues to work without this extension.
