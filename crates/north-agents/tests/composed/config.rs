//! Daemon configurations for the composed Agents scenarios.

use super::icr::ICR_DIGEST;
use super::support::{R, write};
use std::path::Path;

/// Writes a configuration without a provider installation.
pub(super) fn write_config(
    path: &Path,
    repo: &Path,
    rev: &str,
    agents_disabled: bool,
    consumers_disabled: bool,
    agents_alias: &str,
) -> R {
    write(
        path,
        &format!(
            r#"[daemon]
listen = "127.0.0.1:0"
principal = "test-owner"
scope = "test"

[supervisor]
parallelism = 2
recovery_bound = 8

[extensions.{agents_alias}]
git = "file://{repo}"
rev = "{rev}"
package = "north-agents"
disabled = {agents_disabled}

[extensions.consumer-a]
git = "file://{repo}"
rev = "{rev}"
package = "example-agents-consumer-a"
disabled = {consumers_disabled}

[extensions.consumer-b]
git = "file://{repo}"
rev = "{rev}"
package = "example-agents-consumer-b"
disabled = {consumers_disabled}

[extensions.provider-a]
git = "file://{repo}"
rev = "{rev}"
package = "example-tool-provider-a"

[extensions.provider-b]
git = "file://{repo}"
rev = "{rev}"
package = "example-tool-provider-b"

[extensions.standalone]
git = "file://{repo}"
rev = "{rev}"
package = "example-standalone"

"#,
            repo = repo.display()
        ),
    )
}

/// Writes the daemon configuration with a real provider and per-consumer
/// grants over two installed bindings.
pub(super) fn write_service_config(path: &Path, repo: &Path, rev: &str, registry: &Path) -> R {
    write(
        path,
        &format!(
            r#"[daemon]
listen = "127.0.0.1:0"
principal = "test-owner"
scope = "test"

[supervisor]
parallelism = 2
recovery_bound = 8

[inference]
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

[provider.bindings.secondary]
deployment = "upstream"
declared = {{ provider = "acme/edge", wire = "openai.chat", model = "family/model-b", route = "v1/chat/completions", capabilities = {{ modalities = {{ input = {{ text = {{}} }}, output = ["text"] }}, tool_kinds = ["function"] }} }}

[extension_grants."example.agents-consumer-a"]
bindings = ["primary"]

[extension_grants."example.agents-consumer-b"]
bindings = ["secondary"]

[extensions.agents]
git = "file://{repo}"
rev = "{rev}"
package = "north-agents"

[extensions.consumer-a]
git = "file://{repo}"
rev = "{rev}"
package = "example-agents-consumer-a"

[extensions.consumer-b]
git = "file://{repo}"
rev = "{rev}"
package = "example-agents-consumer-b"

[extensions.provider-a]
git = "file://{repo}"
rev = "{rev}"
package = "example-tool-provider-a"

[extensions.provider-b]
git = "file://{repo}"
rev = "{rev}"
package = "example-tool-provider-b"

[extensions.standalone]
git = "file://{repo}"
rev = "{rev}"
package = "example-standalone"

"#,
            repo = repo.display(),
            registry = registry.display()
        ),
    )
}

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
package = "north-conversations"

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
