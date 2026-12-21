//! Support for the composed Agents integration: Git repository, generated
//! build, daemon configuration and readiness.

use super::fixtures;
use north_extension_host::build::BuildProfile;
use north_extension_host::commands::{SyncOptions, SyncOutcome};
use north_extension_host::layout::InstanceRoot;
use north_extension_host::source::{GitRevision, RepositoryUrl};
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

pub(super) type R<T = ()> = Result<T, Box<dyn Error>>;

/// North revision integrated for this stage (Stage C.1 corrective merge).
pub(super) const NORTH_REV: &str = "5916a4512ba94182def2c7f8280469968de3e3e0";
/// Fixture-only daemon bearer credential.
pub(super) const TOKEN: &str = "north-fixture-only-control-secret-00001";

pub(super) fn private_tempdir() -> R<(tempfile::TempDir, PathBuf)> {
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let dir = temp.path().canonicalize()?;
    Ok((temp, dir))
}

pub(super) fn write(path: &Path, content: &str) -> R {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    Ok(())
}

pub(super) fn read(path: &Path) -> R<String> {
    Ok(fs::read_to_string(path)?)
}

pub(super) fn north_extensions_root() -> R<PathBuf> {
    // Integration tests run with the working directory at the package root.
    let package = std::env::current_dir()?.canonicalize()?;
    package
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "workspace root".into())
}

fn git(dir: &Path, args: &[&str]) -> R<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn copy_tracked_project(source: &Path, target: &Path) -> R {
    use std::os::unix::ffi::OsStrExt;
    let source_text = source.to_str().ok_or("source path")?;
    let output = Command::new("git")
        .args(["-C", source_text, "ls-files", "-z"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    if !output.status.success() {
        return Err("git ls-files failed".into());
    }
    fs::create_dir_all(target)?;
    for raw in output.stdout.split(|byte| *byte == 0) {
        if raw.is_empty() {
            continue;
        }
        let relative = PathBuf::from(std::ffi::OsStr::from_bytes(raw));
        let components_valid = !relative.is_absolute()
            && relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)));
        if !components_valid {
            return Err(format!("unexpected tracked path {}", relative.display()).into());
        }
        let from = source.join(&relative);
        let to = target.join(&relative);
        let metadata = fs::symlink_metadata(&from)?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(
                format!("tracked path is not a regular file: {}", relative.display()).into(),
            );
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&from, &to)?;
    }
    Ok(())
}

fn package(repo: &Path, name: &str, manifest: &str, extension: &str, source: &str) -> R {
    let root = repo.join(name);
    write(&root.join("Cargo.toml"), manifest)?;
    write(&root.join("extension.toml"), extension)?;
    write(&root.join("src/lib.rs"), source)?;
    Ok(())
}

/// Builds the candidate repository and returns `(repository, revision)`.
pub(super) fn prepare_repository(dir: &Path) -> R<(PathBuf, String)> {
    let repo = dir.join("extensions-repo");
    copy_tracked_project(&north_extensions_root()?, &repo)?;
    git(&repo, &["init", "--quiet"])?;
    git(
        &repo,
        &["config", "user.email", "north-test@example.invalid"],
    )?;
    git(&repo, &["config", "user.name", "North Test"])?;

    for (name, id) in [
        ("example-agents-consumer-a", "example.agents-consumer-a"),
        ("example-agents-consumer-b", "example.agents-consumer-b"),
    ] {
        package(
            &repo,
            &format!("fixtures/consumers/{name}"),
            &fixtures::consumer_manifest(name),
            &fixtures::CONSUMER_MANIFEST_TOML.replace("example.agents-consumer", id),
            fixtures::CONSUMER_SOURCE,
        )?;
    }
    for (name, extension_id, tool, group) in [
        (
            "example-tool-provider-a",
            "example.tool-provider-a",
            "search",
            "filesystem",
        ),
        (
            "example-tool-provider-b",
            "example.tool-provider-b",
            "web",
            "network",
        ),
    ] {
        package(
            &repo,
            &format!("fixtures/consumers/{name}"),
            &fixtures::provider_manifest(name),
            &fixtures::PROVIDER_A_MANIFEST_TOML.replace("example.tool-provider-a", extension_id),
            &fixtures::PROVIDER_TEMPLATE
                .replace("__TOOL__", tool)
                .replace("__GROUP__", group),
        )?;
    }
    package(
        &repo,
        "fixtures/consumers/example-loop-consumer",
        &fixtures::loop_consumer_manifest(),
        fixtures::LOOP_CONSUMER_MANIFEST_TOML,
        fixtures::LOOP_CONSUMER_SOURCE,
    )?;
    package(
        &repo,
        "fixtures/consumers/example-standalone",
        &fixtures::standalone_manifest(),
        fixtures::STANDALONE_MANIFEST_TOML,
        fixtures::STANDALONE_SOURCE,
    )?;

    let workspace = repo.join("Cargo.toml");
    let text = read(&workspace)?;
    let updated = text.replace(
        "\"crates/north-tools\",",
        "\"crates/north-tools\",\n    \"fixtures/consumers/example-agents-consumer-a\",\n    \"fixtures/consumers/example-agents-consumer-b\",\n    \"fixtures/consumers/example-tool-provider-a\",\n    \"fixtures/consumers/example-tool-provider-b\",\n    \"fixtures/consumers/example-loop-consumer\",\n    \"fixtures/consumers/example-standalone\",",
    );
    if updated == text {
        return Err("workspace members were not updated".into());
    }
    write(&workspace, &updated)?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "--quiet", "-m", "agent fixtures"])?;
    let rev = git(&repo, &["rev-parse", "HEAD"])?;
    Ok((repo, rev))
}

/// Builds a fixture with an independently witnessed tool effect.
pub(super) fn prepare_loop_repository(dir: &Path) -> R<(PathBuf, String)> {
    let (repo, _) = prepare_repository(dir)?;
    let root = repo.join("fixtures/consumers/example-tool-provider-a");
    let manifest = fixtures::provider_manifest("example-tool-provider-a")
        + "north-conversations = { path = \"../../../crates/north-conversations\" }\ntokio = { workspace = true }\n";
    write(&root.join("Cargo.toml"), &manifest)?;
    let extension = fixtures::PROVIDER_A_MANIFEST_TOML.to_owned()
        + "\n[requires.\"north.conversations.store\"]\nversion = \"0.2.0\"\ncardinality = \"exactly-one\"\n";
    write(&root.join("extension.toml"), &extension)?;
    write(&root.join("src/lib.rs"), include_str!("loop_tool.rs.txt"))?;
    git(&repo, &["add", "-A"])?;
    git(
        &repo,
        &["commit", "--quiet", "-m", "witness committed tool calls"],
    )?;
    let rev = git(&repo, &["rev-parse", "HEAD"])?;
    Ok((repo, rev))
}

fn options() -> R<SyncOptions> {
    let mut options = SyncOptions::new(RepositoryUrl::new("https://github.com/JeanVydes/North")?);
    options.north_revision = Some(GitRevision::from_str(NORTH_REV)?);
    options.profile = BuildProfile::Dev;
    options
        .reserved_services
        .insert(north_extension_host::HostServiceDeclaration::new::<
            north_inference_api::ModelCatalogContract,
        >()?);
    options
        .reserved_services
        .insert(north_extension_host::HostServiceDeclaration::new::<
            north_inference_api::InferenceContract,
        >()?);
    options
        .reserved_services
        .insert(north_extension_host::HostServiceDeclaration::new::<
            north_operation_api::OperationContract,
        >()?);
    Ok(options)
}

pub(super) fn sync(config: &Path) -> R<SyncOutcome> {
    Ok(north_extension_host::sync(config, &options()?)?)
}

pub(super) fn root(config: &Path) -> R<InstanceRoot> {
    let root = InstanceRoot::for_config(config)?;
    root.ensure_layout()?;
    Ok(root)
}
