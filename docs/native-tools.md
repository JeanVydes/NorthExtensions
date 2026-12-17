# Native SDK tools

The external host composes the integer calculator and Git-pinned
`norte-tools` `ReadTool` independently. The calculator defaults on when no
read root is provided; set `NORTH_AGENT_CALCULATOR=1` alongside
`NORTH_AGENT_READ_ROOT` to register both, or use `0` to disable the calculator.
The same Norte `ToolRegistry` provides declarations and dispatches typed calls.
The loop preserves approved native parts, structured content, error status and
call identities under per-result and cumulative budgets. The example host
discloses only its authorized text and a safe functional-error message. It
does not send the SDK's read audit metadata, and executor failures still stop
the loop. Any future policy that permits media or references must authorize
those independently; preservation in the SDK domain does not imply a wire
can transmit every part.

Set `NORTH_AGENT_MAX_INFERENCES` (1–16, default 2) and
`NORTH_AGENT_MAX_TOOL_CALLS` (0–32, default 1) to bound the run. The host also
enforces the inference ceiling when assigning child keys. Embedded callers choose
a positive native output-token ceiling per inference or deliberately omit the
parameter; omission is not a token-cost guarantee. This host requests 2048
on each inference, as before. The parent admission fingerprint now includes
rounds, calls, the optional output-token ceiling, and the optional tool-text
projection limit; this does not change RAEP receipt or disclosure semantics.
Invocation, child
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

The host supplies a read-only implementation of the SDK's
`norte_tools::files::FileSystem` port. It pins a descriptor using Linux
`openat2`, rejects symlinks, traversal, mount crossings, hard-linked and
special files, and opens only the checked inode for data access. It has no
path-based fallback. Local cancellation is cooperative: it prevents further
reads and output at the checked boundaries, but cannot interrupt a kernel
call in progress. This single-behavior host permits one queued or running
blocking read per configured root, shared by all bindings. Dropping the waiter
does not free that slot. Until the worker exits, another read fails immediately
with a limit error rather than waiting. The adapter is not a sandbox against
privileged local administration. Read inputs are capped at 128 KiB, rendered
output at 8 KiB plus bounded SDK metadata, and model-visible output at 16 KiB.
The host also rejects a request for more than 100 matches. The original registry SDK
treated the configured match count as a default for explicit requests; the
current Git pin enforces it as a ceiling. The host check is unchanged.

## Search boundary

The original SDK release and inspected Norte revision `8453513` supported
regex selection inside one explicitly named file but provided no directory-wide
search tool. The current Git pin includes bounded search in `norte-tools`.
This host does not register it or supply an authorized enumeration adapter.
The frozen Norte Code #39 grep walks paths and then reopens them, so its
existing boundary is not safe to reuse for confined search.

To exercise only a synthetic file through the live host and North CLI, use the
first vertical's smoke script with `--read-fixture`. For both tools in one loop, use `--read-then-multiply` instead. The script
creates its own temporary directory and does not read files from existing
workspaces.
The normal CI does not call the provider.

The live Linux smoke used Savant 1.4 over the SDK Responses adapter, the
North CLI over loopback RAEP, and the opt-in `ReadTool` profile. One RAEP
invocation performed one read of the newly generated fixture, then returned
its exact unpredictable line. The parent and two distinct child executions
all reached committed Completed observations. Native continuity events were
observed on both children (two and one). No project file or credential
content was sent as model input.

The mixed-tool profile was also exercised with Savant 1.4 through the North
CLI and RAEP. The host read newly generated operands and multiplied them in
the same invocation. It returned the exact expected product after three
distinct, settled child inferences and two authorized tool calls. The parent
completed. Native continuity events were observed in both tool-requesting
inferences.

## Operator instructions

The host can set `NORTH_AGENT_INSTRUCTIONS` at startup to supply nonblank
system text, bounded to 4096 UTF-8 bytes. RAEP callers still supply only a
user task, not a system role. The host fingerprints the exact instructions
for admission; they are not returned or logged by the operation. This text
**is sent to the model** and may be quoted in its answer, so never put
credentials or private policy there. Instructions do not grant permissions;
the host still enforces tool authority separately.
