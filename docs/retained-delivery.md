# Retained delivery

The standard North domain `north-conversations` and the `north-agents` /
`north-tools` contracts come from the pinned North revision; NorthExtensions
contains only optional implementations and behavior, including
`north-conversations-jsonl`, Filesystem, Shell, Compaction and Agent Loop.

The shell jobs operation opts into North's host-owned retained delivery with a
64 KiB reservation and a 60-second lifetime. The retained value is the original
operation response. Shell job state and captured output remain owned by the shell
registry. A response exceeding the reservation cannot be recovered by repeating
the operation.

The Agent Loop continues to own its execution results, observations and input
reconciliation. It uses North's transient operation admission to avoid copying
those results into a second store. RAEP operation executions and native loop
executions retain distinct identities. The loop records the authenticated
principal and RAEP session with each operation-originated execution. Its RAEP
controls check that binding before observing, awaiting, cancelling or removing
pending input. Reconnecting to the same authorized session permits access while
the native record remains available. A different session cannot use the
execution identifier to retrieve or control it.

These guarantees cover the lifetime of the running process and the loop's
bounded native retention. They do not provide durable recovery after restart.
