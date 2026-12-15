# Native SDK tools

The external host selects either the original integer calculator or, when
`NORTH_AGENT_READ_ROOT` is set, the published `norte-tools 0.1.0` `ReadTool`.
The loop derives declarations from the same Norte `ToolRegistry` that dispatches
typed calls. It retains the native call IDs and inference continuity, and feeds
only bounded text to the model, not the SDK's structured audit projection.

Set `NORTH_AGENT_MAX_INFERENCES` (1–16, default 2) and
`NORTH_AGENT_MAX_TOOL_CALLS` (0–32, default 1) to bound the run. The host also
enforces the inference ceiling when assigning child keys. Invocation, child
inference, and tool grants are distinct. Revoking a tool denies future access
and suppresses tool output if seen at a subsequent check. It does not cancel
the parent, retract output already released to the loop, or fence a provider
request that is already being submitted.

## Authorized directory

Set `NORTH_AGENT_READ_ROOT` only to a dedicated, trusted local Linux directory
containing data approved for the selected provider: **read text is sent to
the model on the next turn**. The directory must be absolute, not `/`, and is
provided by the operator, not chosen by the model. Do not use a home directory,
repository containing secrets, network filesystem, or untrusted mount. No
write, edit, shell, browser, or arbitrary directory selection is registered.

The host supplies a read-only implementation of the published
`norte_tools::files::FileSystem` port. It pins a descriptor using Linux
`openat2`, rejects symlinks, traversal, mount crossings, hard-linked and
special files, and opens only the checked inode for data access. It has no
path-based fallback. Local cancellation is cooperative: it prevents further
reads and output at the checked boundaries, but cannot interrupt a kernel
call in progress. The adapter is not a sandbox against privileged local
administration. Read inputs are capped at 128 KiB, rendered output at 8 KiB
plus bounded SDK metadata, and model-visible output at 16 KiB. The host
also rejects a request for more than 100 matches: in SDK 0.1.0 the configured
match count is a default, not a ceiling for explicit requests.

## Search boundary

SDK 0.1.0 and the inspected Norte main revision `8453513` support regex
selection inside one explicitly named file. They do not publish a directory
enumeration port or a directory-wide search tool. The frozen Norte Code #39
grep walks paths and then reopens them, so its existing boundary is not safe
to reuse for a confined search. The next upstream proposal should evaluate a
bounded, independently injectable search capability in `norte-tools`, keeping
authority over traversal and opening in the host. Neither SDK nor North is
changed in this slice.

To exercise only a synthetic file through the live host and North CLI, use the
first vertical's smoke script with `--read-fixture`. The script generates its
own temporary directory and does not read files from an existing workspace.
The normal CI does not call the provider.

The live Linux smoke used Savant 1.4 over the SDK Responses adapter, the
North CLI over loopback RAEP, and the opt-in `ReadTool` profile. One RAEP
invocation performed one read of the newly generated fixture, then returned
its exact unpredictable line. The parent and two distinct child executions
all reached committed Completed observations. Native continuity events were
observed on both children (two and one). No project file or credential
content was sent as model input.
