//! Exercise confinement through the published tool provider and native executor.
#![cfg(target_os = "linux")]

use norte_core::{AnyFunction, Part, ToolContext};
use north_extension_api::{Extension, ExtensionContext, ExtensionError};
use north_extension_host::{InstanceRoot, NoHostServices, Registration, initialize_all};
use north_tools::ToolProviderContract;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use tokio_util::sync::CancellationToken;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn slot() -> &'static Mutex<Option<Arc<dyn AnyFunction>>> {
    static TOOL: OnceLock<Mutex<Option<Arc<dyn AnyFunction>>>> = OnceLock::new();
    TOOL.get_or_init(Mutex::default)
}

struct Consumer;
#[async_trait::async_trait]
impl Extension for Consumer {
    async fn initialize(
        &mut self,
        context: &mut ExtensionContext<'_>,
    ) -> Result<(), ExtensionError> {
        let provider = context.require::<ToolProviderContract>()?;
        let mut tools = provider
            .tools()
            .await
            .map_err(|_| ExtensionError::message("provider failed"))?;
        let tool = tools
            .pop()
            .ok_or_else(|| ExtensionError::message("missing tool"))?;
        *slot()
            .lock()
            .map_err(|_| ExtensionError::message("tool slot poisoned"))? = Some(tool.function);
        Ok(())
    }
    async fn shutdown(&mut self) -> Result<(), ExtensionError> {
        Ok(())
    }
}

fn consumer() -> Box<dyn Extension> {
    Box::new(Consumer)
}

#[derive(Serialize)]
struct Read<'a> {
    path: &'a str,
}

async fn execute(tool: &dyn AnyFunction, path: &str, context: &ToolContext) -> R<bool> {
    let bytes = serde_json::to_vec(&Read { path })?;
    let args = serde_json::from_slice(&bytes)?;
    let result = tool.execute(context, &args).await;
    Ok(result.is_ok_and(|output| {
        !output.is_error
            && output
                .parts
                .iter()
                .any(|p| matches!(p, Part::Text(t) if t.text.contains("inside-marker")))
    }))
}

fn register(bytes: &[u8], factory: fn() -> Box<dyn Extension>) -> R<Registration> {
    Ok(Registration::new(
        north_extension_host::manifest::parse(bytes)?,
        None,
        north_extension_host::ManifestDigest::parse_hex("ab".repeat(32))?,
        factory,
    ))
}

fn make_root(base: &Path) -> R<InstanceRoot> {
    let root = InstanceRoot::for_config(&base.join("north.toml"))?;
    root.ensure_layout()?;
    Ok(root)
}

#[tokio::test]
async fn confined_reads_pin_the_root_reject_aliases_and_revoke() -> R {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let directory = base.join("allowed");
    std::fs::create_dir(&directory)?;
    std::fs::write(directory.join("file"), "inside-marker")?;
    std::fs::write(base.join("outside"), "inside-marker")?;
    std::os::unix::fs::symlink(base.join("outside"), directory.join("link"))?;
    std::fs::hard_link(base.join("outside"), directory.join("hard"))?;
    assert!(
        std::process::Command::new("mkfifo")
            .arg(directory.join("fifo"))
            .status()?
            .success()
    );
    std::fs::write(directory.join("large"), vec![b'x'; 129 * 1024])?;
    let root = make_root(&base)?;
    let extension_id = north_extension_api::ExtensionId::new("north.confined-files")?;
    let settings = root.extension_dir(&extension_id);
    std::fs::create_dir_all(&settings)?;
    std::fs::write(
        settings.join("config.toml"),
        format!("root = {directory:?}\n"),
    )?;
    let consumer_manifest = br#"
[extension]
id = "example.consumer"
name = "Consumer"
version = "0.1.0"
[compatibility]
extension_api = "0.1.0"
[requires."north.tools.provider"]
version = "=1.0.0"
cardinality = "exactly-one"
"#;
    let registrations = vec![
        register(
            include_bytes!("../extension.toml"),
            north_confined_files::extension,
        )?,
        register(consumer_manifest, consumer)?,
    ];
    let running = initialize_all(registrations, &root, &NoHostServices).await?;
    let tool = slot()
        .lock()
        .map_err(|_| "slot poisoned")?
        .take()
        .ok_or("tool missing")?;
    let context = ToolContext::new();
    assert!(execute(&*tool, "file", &context).await?);
    for path in [
        "../outside",
        "link",
        "hard",
        "fifo",
        "large",
        "/etc/passwd",
        "/proc/self/fd/0",
    ] {
        assert!(!execute(&*tool, path, &context).await?, "{path}");
    }
    let moved = base.join("original");
    std::fs::rename(&directory, &moved)?;
    std::fs::create_dir(&directory)?;
    std::fs::write(directory.join("file"), "replacement")?;
    assert!(
        execute(&*tool, "file", &context).await?,
        "root identity changed"
    );
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let cancelled = ToolContext::new().with_cancellation(cancellation);
    assert!(!execute(&*tool, "file", &cancelled).await?);
    running.shutdown().await?;
    assert!(
        !execute(&*tool, "file", &context).await?,
        "revoked tool remained usable"
    );
    Ok(())
}
