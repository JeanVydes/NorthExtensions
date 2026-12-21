//! Real TOML configuration trees loaded through the extension lifecycle.

#![cfg(feature = "native")]

#[path = "support/host.rs"]
mod host;

#[path = "configuration/resources.rs"]
mod resources;

use north_agents::AgentRegistry;
use std::fs;
use std::path::Path;
use std::sync::Arc;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn write(root: &Path, relative: &str, content: &str) -> R {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    Ok(())
}

fn agent(id: &str) -> String {
    format!("id = \"{id}\"\nname = \"Agent {id}\"\n[instructions]\ntext = \"Do the work.\"\n")
}

async fn load(root: &Path) -> Result<Arc<dyn AgentRegistry>, String> {
    host::registry(root).await
}

async fn failure(root: &Path) -> String {
    load(root).await.err().unwrap_or_default()
}

#[tokio::test]
async fn real_toml_files_preserve_instructions_and_order() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let inline = "Café ☕\nsecond line\tkept exactly";
    write(
        root,
        "agents/build.toml",
        &format!("id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"\"\"{inline}\"\"\"\n"),
    )?;
    let from_file = "Línea uno\n\nLínea dos con ñ y emoji 🚀\n";
    write(root, "prompts/review.md", from_file)?;
    write(
        root,
        "agents/review.toml",
        "id = \"review\"\nname = \"Review\"\n[instructions]\nfile = \"prompts/review.md\"\n",
    )?;
    write(root, "config.toml", "default = \"build\"\n")?;

    let registry = load(root).await.map_err(std::io::Error::other)?;
    let listed: Vec<String> = registry
        .list()
        .into_iter()
        .map(|definition| definition.id.to_string())
        .collect();
    assert_eq!(listed, vec!["build", "review"]);
    assert_eq!(
        registry.default_agent().map(|agent| agent.id.to_string()),
        Some("build".to_owned())
    );
    assert_eq!(
        registry
            .get(&"build".parse().map_err(std::io::Error::other)?)
            .map(|agent| agent.instructions.as_str().to_owned()),
        Some(inline.to_owned())
    );
    assert_eq!(
        registry
            .get(&"review".parse().map_err(std::io::Error::other)?)
            .map(|agent| agent.instructions.as_str().to_owned()),
        Some(from_file.to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn identity_comes_from_the_declared_id_not_the_file_name() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/unrelated-file.toml",
        &agent("stable.identity"),
    )?;
    let registry = load(root).await.map_err(std::io::Error::other)?;
    assert!(registry.get(&"stable.identity".parse().unwrap()).is_some());
    Ok(())
}

#[tokio::test]
async fn empty_registry_is_valid_and_creates_nothing() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let registry = load(root).await.map_err(std::io::Error::other)?;
    assert!(registry.list().is_empty());
    assert!(registry.default_agent().is_none());
    assert_eq!(fs::read_dir(root)?.count(), 0, "no demo agents are written");

    write(root, "config.toml", "")?;
    let registry = load(root).await.map_err(std::io::Error::other)?;
    assert!(registry.list().is_empty());
    Ok(())
}

#[tokio::test]
async fn duplicate_ids_and_missing_defaults_are_rejected() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/one.toml", &agent("build"))?;
    write(root, "agents/two.toml", &agent("build"))?;
    let error = failure(root).await;
    assert!(error.contains("duplicate agent identity"), "{error}");
    assert!(error.contains("agents/two.toml"), "{error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/one.toml", &agent("build"))?;
    write(root, "config.toml", "default = \"ghost\"\n")?;
    let error = failure(root).await;
    assert!(
        error.contains("default agent ghost is not defined"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn invalid_generation_and_unknown_fields_are_rejected() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/bad.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[generation]\ntemperature = -1.0\n",
    )?;
    let error = failure(root).await;
    assert!(
        error.contains("invalid agent generation parameters"),
        "{error}"
    );

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/bad.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[generation]\ntemprature = 0.2\n",
    )?;
    let error = failure(root).await;
    assert!(
        error.contains("unknown agent configuration field"),
        "{error}"
    );

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/bad.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\nextra = 1\n",
    )?;
    let error = failure(root).await;
    assert!(
        error.contains("invalid agent configuration document"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn ambiguous_models_and_malformed_selectors_are_rejected() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/bad.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[model]\nbinding = \"one\"\nprovider = \"two\"\nmodel = \"three\"\n",
    )?;
    assert_ne!(failure(root).await, "");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/bad.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[[tools.include]]\nextension = \"north.filesystem\"\ntool = \"read\"\ngroup = \"readonly\"\n",
    )?;
    assert_ne!(failure(root).await, "");
    Ok(())
}

#[tokio::test]
async fn prompt_paths_must_stay_within_prompts() -> R {
    for path in [
        "/etc/passwd",
        "prompts/../secret.md",
        "outside.md",
        "./prompts/a.md",
    ] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        write(root, "secret.md", "private")?;
        write(
            root,
            "agents/bad.toml",
            &format!("id = \"build\"\nname = \"Build\"\n[instructions]\nfile = \"{path}\"\n"),
        )?;
        let error = failure(root).await;
        assert!(
            error.contains("invalid agent instructions path"),
            "{path}: {error}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn uninstalled_model_reference_still_publishes() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/build.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[model]\nbinding = \"not-installed-here\"\n",
    )?;
    let registry = load(root).await.map_err(std::io::Error::other)?;
    assert!(registry.get(&"build".parse().unwrap()).is_some());
    Ok(())
}
