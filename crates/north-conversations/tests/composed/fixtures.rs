//! Fixture package sources for the composed-host integration.

pub(super) const CONSUMER_MANIFEST: &str = r#"[package]
name = "example-conversations-consumer"
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
publish = false

[dependencies]
north-conversations = { git = "CONVERSATIONS_URL", rev = "CONVERSATIONS_REV", default-features = false }
example-conversations-handoff = { path = "../example-conversations-handoff" }
north-extension-api = { workspace = true }
async-trait = { workspace = true }
norte-core = { workspace = true }
tokio = { workspace = true }
"#;

pub(super) const CONSUMER_MANIFEST_TOML: &str = r#"[extension]
id = "example.conversations-consumer"
name = "Example Conversations Consumer"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"

[provides."example.handoff"]
version = "0.1.0"

[requires."north.conversations.store"]
version = "0.1.0"
cardinality = "exactly-one"
"#;

pub(super) const CONSUMER_SOURCE: &str = include_str!("consumer.rs.txt");

pub(super) const HANDOFF_MANIFEST: &str = r#"[package]
name = "example-conversations-handoff"
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
publish = false

[dependencies]
north-conversations = { git = "CONVERSATIONS_URL", rev = "CONVERSATIONS_REV", default-features = false }
north-extension-api = { workspace = true }
norte-core = { workspace = true }
"#;

pub(super) const HANDOFF_SOURCE: &str = include_str!("handoff.rs.txt");

pub(super) const OBSERVER_MANIFEST: &str = r#"[package]
name = "example-conversations-observer"
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
publish = false

[dependencies]
example-conversations-handoff = { path = "../example-conversations-handoff" }
north-conversations = { git = "CONVERSATIONS_URL", rev = "CONVERSATIONS_REV", default-features = false }
north-extension-api = { workspace = true }
norte-core = { workspace = true }
async-trait = { workspace = true }
tokio = { workspace = true }
"#;

pub(super) const OBSERVER_MANIFEST_TOML: &str = r#"[extension]
id = "example.conversations-observer"
name = "Example Conversations Observer"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"

[requires."north.conversations.store"]
version = "0.1.0"
cardinality = "exactly-one"

[requires."example.handoff"]
version = "0.1.0"
cardinality = "exactly-one"
"#;

pub(super) const OBSERVER_SOURCE: &str = include_str!("observer.rs.txt");

pub(super) const STANDALONE_MANIFEST: &str = r#"[package]
name = "example-standalone"
version = "0.1.0"
edition = "2024"
rust-version = "1.94"
publish = false

[dependencies]
north-extension-api = { workspace = true }
async-trait = { workspace = true }
"#;

pub(super) const STANDALONE_MANIFEST_TOML: &str = r#"[extension]
id = "example.standalone"
name = "Example Standalone"
version = "0.1.0"
license = "MIT"

[compatibility]
extension_api = "0.1.0"
"#;

pub(super) const STANDALONE_SOURCE: &str = r#"//! Fixture extension independent of Conversations.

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
