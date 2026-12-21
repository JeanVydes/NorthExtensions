# Filesystem extension decision

The C.4 confinement backend is test infrastructure only. The Linux fixture
under the Agent Loop integration tests exercises the native SDK Read tool and
its authority and worker boundaries.

After C.4 is completed, independently reviewed and authorized for integration,
the official `north-filesystem` extension will use the canonical identity
`north.filesystem`. It will configure and contribute the existing Norte SDK
Read, Write, Edit and Search tools through `ToolProviderContract`. Read, Write
and Edit share one SDK `LocalFileSystem` instance. Search uses the SDK's native
search source contract. Each tool is independently configurable.

The extension owns configuration and dependency injection. The SDK owns
filesystem operations, path handling, atomic writes, execution and security
guarantees. The agreed process-accessible filesystem semantics do not provide
a sandbox. The extension will not add per-tool backends, custom confinement,
a filesystem service or a separate blocking executor. Shell remains a separate
process-execution concern. North and Agent Loop remain filesystem agnostic.
