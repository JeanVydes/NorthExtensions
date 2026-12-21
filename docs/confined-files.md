# Confined file reads

The optional `north-confined-files` extension provides a read-only native
tool on Linux. Configure an absolute dedicated directory in its extension
instance `config.toml`.

```toml
root = "/srv/north/agent-readable"
```

The provider pins the directory identity at initialization. Relative paths
are resolved with Linux `openat2` beneath that directory, without symlink,
magic-link or mount traversal. The opened object must be a regular file
with one hard link. Renaming the root does not redirect the pinned handle.
Reads are bounded to 128 KiB and model-facing output to 8 KiB. Cancellation
and revocation are checked around the read, and blocking workers retain their
permits until they exit. Shutdown revokes new work and drains tracked workers.

The operator must control the root and its contents. The provider requires
Linux kernel support for the confinement primitives and fails closed when
unavailable. A privileged local actor can change files or the host itself.
Tool access still requires the agent's explicit provider selection and the
host's extension composition.
