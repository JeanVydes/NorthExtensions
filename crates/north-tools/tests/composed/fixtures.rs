//! Tool fixture sources and manifests.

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
north-tools = { path = \"../../../crates/north-tools\" }
norte-core = { workspace = true }
async-trait = { workspace = true }
serde_json = { workspace = true }
";

pub(super) fn provider_a_manifest() -> String {
    manifest("example-tool-provider-a", COMMON)
}

pub(super) fn provider_b_manifest() -> String {
    manifest("example-tool-provider-b", COMMON)
}

pub(super) fn consumer_manifest() -> String {
    manifest("example-tool-consumer", COMMON)
}

pub(super) const PROVIDER_A_MANIFEST_TOML: &str = "[extension]
id = \"example.tool-provider-a\"
name = \"Tool Provider A\"
version = \"0.1.0\"
license = \"MIT\"

[compatibility]
extension_api = \"0.1.0\"

[provides.\"north.tools.provider\"]
version = \"1.0.0\"
";

pub(super) const PROVIDER_B_MANIFEST_TOML: &str = "[extension]
id = \"example.tool-provider-b\"
name = \"Tool Provider B\"
version = \"0.1.0\"
license = \"MIT\"

[compatibility]
extension_api = \"0.1.0\"

[provides.\"north.tools.provider\"]
version = \"1.0.0\"
";

pub(super) const CONSUMER_MANIFEST_TOML: &str = "[extension]
id = \"example.tool-consumer\"
name = \"Tool Consumer\"
version = \"0.1.0\"
license = \"MIT\"

[compatibility]
extension_api = \"0.1.0\"

[requires.\"north.tools.provider\"]
version = \"1.0.0\"
cardinality = \"zero-or-more\"
";

pub(super) const PROVIDER_A_SOURCE: &str = include_str!("tool_provider_a.rs.txt");
pub(super) const PROVIDER_B_SOURCE: &str = include_str!("tool_provider_b.rs.txt");
pub(super) const CONSUMER_SOURCE: &str = include_str!("tool_consumer.rs.txt");
