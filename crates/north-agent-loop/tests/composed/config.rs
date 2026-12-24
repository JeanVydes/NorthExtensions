//! Daemon configurations for the composed Agent Loop scenarios.

use super::icr::ICR_DIGEST;
use super::support::{R, write};
use std::path::Path;

/// Writes the loop composition without a provider installation.
pub(super) fn write_loop_config(path: &Path, repo: &Path, rev: &str) -> R {
    write(path, &loop_config(repo, rev, None))
}

/// Writes the loop composition with a real provider and binding.
pub(super) fn write_loop_service_config(path: &Path, repo: &Path, rev: &str, registry: &Path) -> R {
    write(path, &loop_config(repo, rev, Some(registry)))
}

fn loop_config(repo: &Path, rev: &str, registry: Option<&Path>) -> String {
    let provider = match registry {
        Some(registry) => format!(
            r#"[inference]
default_binding = "primary"

[provider]
registry = {{ path = "{registry}", digest = "{ICR_DIGEST}" }}
activation_limit = 8

[provider.deployments.upstream]
service = "https://api.openai.com/v1"
proxy = "http://127.0.0.1:9/v1"
authority = "local-ci"
authentication = {{ scheme = "bearer" }}
credential_env = "OPENAI_API_KEY"

[provider.bindings.primary]
deployment = "upstream"
declared = {{ provider = "acme/edge", wire = "openai.chat", model = "family/model-a", route = "v1/chat/completions", capabilities = {{ modalities = {{ input = {{ text = {{}} }}, output = ["text"] }}, tool_kinds = ["function"] }} }}
"#,
            registry = registry.display()
        ),
        None => String::new(),
    };
    format!(
        r#"[daemon]
listen = "127.0.0.1:0"
principal = "test-owner"
scope = "test"

[supervisor]
parallelism = 2
recovery_bound = 8

[extensions.agents]
git = "file://{repo}"
rev = "{rev}"
package = "north-agents"

[extensions.conversations]
git = "file://{repo}"
rev = "{rev}"
package = "north-conversations-jsonl"

[extensions.agent-loop]
git = "file://{repo}"
rev = "{rev}"
package = "north-agent-loop"

[extensions.loop-consumer]
git = "file://{repo}"
rev = "{rev}"
package = "example-loop-consumer"

{provider}"#,
        repo = repo.display(),
        rev = rev,
    )
}
