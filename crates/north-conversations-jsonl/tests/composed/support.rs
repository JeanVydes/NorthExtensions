//! Support for the real composed-host integration: Git repositories,
//! configuration, synchronization and daemon process control.

use super::fixtures::{
    CONSUMER_MANIFEST, CONSUMER_MANIFEST_TOML, CONSUMER_SOURCE, HANDOFF_MANIFEST, HANDOFF_SOURCE,
    OBSERVER_MANIFEST, OBSERVER_MANIFEST_TOML, OBSERVER_SOURCE, STANDALONE_MANIFEST,
    STANDALONE_MANIFEST_TOML, STANDALONE_SOURCE,
};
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

/// North revision carrying the Conversations standard domain (D.1).
pub(super) const NORTH_REV: &str = "a70a347cfac0399629be83369501673063585b4a";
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

fn commit(dir: &Path, message: &str) -> R<String> {
    git(dir, &["add", "-A"])?;
    git(dir, &["commit", "--quiet", "-m", message])?;
    git(dir, &["rev-parse", "HEAD"])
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

/// Creates the candidate workspace repository with a fixture consumer.
///
/// Returns `(repository, conversations revision, consumer revision)`.
pub(super) fn prepare_repository(dir: &Path) -> R<(PathBuf, String, String)> {
    let repo = dir.join("extensions-repo");
    copy_tracked_project(&north_extensions_root()?, &repo)?;
    git(&repo, &["init", "--quiet"])?;
    git(
        &repo,
        &["config", "user.email", "north-test@example.invalid"],
    )?;
    git(&repo, &["config", "user.name", "North Test"])?;
    let rev1 = commit(&repo, "candidate workspace")?;

    let consumer = repo
        .join("fixtures")
        .join("consumers")
        .join("example-conversations-consumer");
    let _url = format!("file://{}", repo.display());
    write(
        &consumer.join("Cargo.toml"),
        &CONSUMER_MANIFEST
            .replace("CONVERSATIONS_URL", "https://github.com/JeanVydes/North")
            .replace("CONVERSATIONS_REV", NORTH_REV),
    )?;
    write(&consumer.join("extension.toml"), CONSUMER_MANIFEST_TOML)?;
    write(&consumer.join("src").join("lib.rs"), CONSUMER_SOURCE)?;
    let handoff = repo
        .join("fixtures")
        .join("consumers")
        .join("example-conversations-handoff");
    write(
        &handoff.join("Cargo.toml"),
        &HANDOFF_MANIFEST
            .replace("CONVERSATIONS_URL", "https://github.com/JeanVydes/North")
            .replace("CONVERSATIONS_REV", NORTH_REV),
    )?;
    write(&handoff.join("src").join("lib.rs"), HANDOFF_SOURCE)?;
    let observer = repo
        .join("fixtures")
        .join("consumers")
        .join("example-conversations-observer");
    write(
        &observer.join("Cargo.toml"),
        &OBSERVER_MANIFEST
            .replace("CONVERSATIONS_URL", "https://github.com/JeanVydes/North")
            .replace("CONVERSATIONS_REV", NORTH_REV),
    )?;
    write(&observer.join("extension.toml"), OBSERVER_MANIFEST_TOML)?;
    write(&observer.join("src").join("lib.rs"), OBSERVER_SOURCE)?;
    let standalone = repo
        .join("fixtures")
        .join("consumers")
        .join("example-standalone");
    write(&standalone.join("Cargo.toml"), STANDALONE_MANIFEST)?;
    write(&standalone.join("extension.toml"), STANDALONE_MANIFEST_TOML)?;
    write(&standalone.join("src").join("lib.rs"), STANDALONE_SOURCE)?;
    let workspace = repo.join("Cargo.toml");
    let text = read(&workspace)?;
    let updated = text.replace(
        "\"crates/north-conversations-jsonl\",",
        "\"crates/north-conversations-jsonl\",\n    \"fixtures/consumers/example-conversations-consumer\",\n    \"fixtures/consumers/example-conversations-handoff\",\n    \"fixtures/consumers/example-conversations-observer\",\n    \"fixtures/consumers/example-standalone\",",
    );
    if updated == text {
        return Err("workspace members were not updated".into());
    }
    write(&workspace, &updated)?;
    let rev2 = commit(&repo, "fixture consumer")?;
    Ok((repo, rev1, rev2))
}

/// Writes a daemon configuration declaring the composed extensions.
pub(super) fn write_config(
    path: &Path,
    repo: &Path,
    conversations_rev: &str,
    consumer_rev: &str,
    conversations_disabled: bool,
    conversations_alias: &str,
    consumers_disabled: bool,
) -> R {
    write(
        path,
        &format!(
            r#"[daemon]
listen = "127.0.0.1:0"
principal = "test-owner"
scope = "test"

[supervisor]
parallelism = 1
recovery_bound = 8

[extensions.{conversations_alias}]
git = "file://{repo}"
rev = "{conversations_rev}"
package = "north-conversations-jsonl"
disabled = {conversations_disabled}

[extensions.consumer]
git = "file://{repo}"
rev = "{consumer_rev}"
package = "example-conversations-consumer"
disabled = {consumers_disabled}

[extensions.observer]
git = "file://{repo}"
rev = "{consumer_rev}"
package = "example-conversations-observer"
disabled = {consumers_disabled}

[extensions.standalone]
git = "file://{repo}"
rev = "{consumer_rev}"
package = "example-standalone"
"#,
            repo = repo.display()
        ),
    )
}

fn options() -> R<SyncOptions> {
    let mut options = SyncOptions::new(RepositoryUrl::new("https://github.com/JeanVydes/North")?);
    options.north_revision = Some(GitRevision::from_str(NORTH_REV)?);
    options.profile = BuildProfile::Dev;
    // The real daemon provides the operation contribution capability.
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

/// Reads one plugin directory tree into sorted path/content pairs.
pub(super) fn snapshot_tree(root: &Path) -> R<Vec<(PathBuf, Vec<u8>)>> {
    fn walk(dir: &Path, base: &Path, entries: &mut Vec<(PathBuf, Vec<u8>)>) -> R {
        let mut names: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        names.sort();
        for path in names {
            let relative = path
                .strip_prefix(base)
                .map_err(|_| "tree path")?
                .to_path_buf();
            if path.is_dir() {
                walk(&path, base, entries)?;
            } else {
                entries.push((relative, fs::read(&path)?));
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(root, root, &mut entries)?;
    Ok(entries)
}
