//! Fixture package sources and manifests for the composed-host integration.

fn manifest(name: &str, dependencies: &str) -> String {
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
publish = false

[dependencies]
{dependencies}
"#
    )
}

const COMMON: &str = "north-extension-api = { workspace = true }
north-agents = { path = \"../../../crates/north-agents\" }
north-tools = { path = \"../../../crates/north-tools\" }
norte-core = { workspace = true }
async-trait = { workspace = true }
serde_json = { workspace = true }
";

pub(super) fn consumer_manifest(name: &str) -> String {
    manifest(
        name,
        &format!("{COMMON}north-inference-api = {{ workspace = true }}\n"),
    )
}

pub(super) fn provider_manifest(name: &str) -> String {
    manifest(name, COMMON)
}

pub(super) fn loop_consumer_manifest() -> String {
    manifest(
        "example-loop-consumer",
        "north-extension-api = { workspace = true }
north-tools = { path = \"../../../crates/north-tools\" }
north-agent-loop = { path = \"../../../crates/north-agent-loop\" }
north-conversations = { path = \"../../../crates/north-conversations\" }
norte-core = { workspace = true }
async-trait = { workspace = true }
tokio = { workspace = true }
tokio-util = { workspace = true }
",
    )
}

pub(super) fn standalone_manifest() -> String {
    manifest(
        "example-standalone",
        "north-extension-api = { workspace = true }\nasync-trait = { workspace = true }\n",
    )
}

pub(super) const CONSUMER_MANIFEST_TOML: &str = r#"[extension]
id = "example.agents-consumer"
name = "Agents Consumer"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"

[requires."north.agents.registry"]
version = "0.1.0"
cardinality = "exactly-one"

[requires."north.inference.catalog"]
version = "1.0.0"
cardinality = "exactly-one"

[requires."north.tools.provider"]
version = "1.0.0"
cardinality = "zero-or-more"
"#;

pub(super) const PROVIDER_A_MANIFEST_TOML: &str = r#"[extension]
id = "example.tool-provider-a"
name = "Tool Provider A"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"

[provides."north.tools.provider"]
version = "1.0.0"
"#;

pub(super) const STANDALONE_MANIFEST_TOML: &str = r#"[extension]
id = "example.standalone"
name = "Example Standalone"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"
"#;

pub(super) const LOOP_CONSUMER_MANIFEST_TOML: &str = r#"[extension]
id = "example.loop-consumer"
name = "Loop Consumer"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"

[requires."north.tools.provider"]
version = "1.0.0"
cardinality = "zero-or-more"

[requires."north.agent-loop.execute"]
version = "0.1.0"
cardinality = "exactly-one"

[requires."north.conversations.store"]
version = "0.1.0"
cardinality = "exactly-one"
"#;

/// Consumer of the installed agent loop.
pub(super) const LOOP_CONSUMER_SOURCE: &str = include_str!("loop_consumer.rs.txt");
/// Consumer of the shared Agents registry.
pub(super) const CONSUMER_SOURCE: &str = include_str!("consumer.rs.txt");
/// Tool provider template: `__TOOL__` and `__GROUP__` are substituted.
pub(super) const PROVIDER_TEMPLATE: &str = include_str!("tool_provider.rs.txt");
/// Extension independent of Agents.
pub(super) const STANDALONE_SOURCE: &str = r#"//! Fixture extension independent of Agents.

use async_trait::async_trait;
use north_extension_api::{Extension, ExtensionContext, ExtensionError};

struct Standalone;

#[async_trait]
impl Extension for Standalone {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        std::fs::write(context.directory().root().join("marker.txt"), "standalone\n")
            .map_err(|_| ExtensionError::message("standalone marker write failed"))
    }

    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

/// Fixed conventional factory for this package.
pub fn extension() -> Box<dyn Extension> {
    Box::new(Standalone)
}
"#;
