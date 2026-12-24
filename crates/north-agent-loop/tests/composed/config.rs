//! Daemon configurations for the composed Agent Loop scenarios.

use super::icr::ICR_DIGEST;
use super::support::{R, write};
use std::path::Path;

/// Writes the loop composition without a provider installation.
pub(super) fn write_loop_config(path: &Path, repo: &Path, rev: &str) -> R {
    write(path, &loop_config(path, repo, rev, None))
}

/// Writes the loop composition with a real provider and binding.
pub(super) fn write_loop_service_config(path: &Path, repo: &Path, rev: &str, registry: &Path) -> R {
    write(path, &loop_config(path, repo, rev, Some(registry)))
}

/// Standard North Agents directory colocated with a test configuration.
pub(super) fn agent_root(config_path: &Path) -> std::path::PathBuf {
    config_path
        .parent()
        .map(|parent| parent.join("agents"))
        .unwrap_or_else(|| std::path::PathBuf::from("agents"))
}

/// Installs a default agent definition in the standard directory.
pub(super) fn install_agent(
    config_path: &Path,
    default: &str,
    definition: &str,
) -> R {
    let root = agent_root(config_path);
    write(&root.join("config.toml"), &format!("default = \"{default}\"\n"))?;
    write(&root.join(format!("agents/{default}.toml")), definition)?;
    Ok(())
}

fn loop_config(
    path: &Path,
    repo: &Path,
    rev: &str,
    registry: Option<&Path>,
) -> String {
    let agents = agent_root(path);
    let agents = agents.to_string_lossy();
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

[agents]
directory = "{agents}"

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
