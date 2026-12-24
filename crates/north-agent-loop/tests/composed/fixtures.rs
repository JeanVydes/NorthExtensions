//! Fixture package sources and manifests for the composed Agent Loop tests.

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

const PROVIDER_DEPS: &str = "north-extension-api = { workspace = true }
north-tools = { path = \"../../../crates/north-tools\" }
norte-core = { workspace = true }
async-trait = { workspace = true }
serde_json = { workspace = true }
";

pub(super) fn provider_manifest(name: &str) -> String {
    manifest(name, PROVIDER_DEPS)
}

pub(super) fn loop_consumer_manifest() -> String {
    manifest(
        "example-loop-consumer",
        "north-extension-api = { workspace = true }
north-tools = { path = \"../../../crates/north-tools\" }
north-agent-loop = { path = \"../../../crates/north-agent-loop\" }
north-conversations-jsonl = { path = \"../../../crates/north-conversations-jsonl\" }
norte-core = { workspace = true }
async-trait = { workspace = true }
serde_json = { workspace = true }
tokio = { workspace = true }
tokio-util = { workspace = true }
",
    )
}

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
version = "0.2.0"
cardinality = "exactly-one"

[requires."north.agent-loop.external-input"]
version = "0.1.0"
cardinality = "zero-or-one"

[requires."north.conversations.store"]
version = "0.2.0"
cardinality = "exactly-one"
"#;

/// Consumer of the installed agent loop.
pub(super) const LOOP_CONSUMER_SOURCE: &str = include_str!("loop_consumer.rs.txt");
/// Tool provider template: `__TOOL__` and `__GROUP__` are substituted.
pub(super) const PROVIDER_TEMPLATE: &str = include_str!("tool_provider.rs.txt");
