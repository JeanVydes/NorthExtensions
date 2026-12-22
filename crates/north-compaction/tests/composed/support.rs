//! Minimal repository builder, HTTP witness handle, and ICR locator for the
//! composed `north-compaction` host test.

use north_extension_host::build::BuildProfile;
use north_extension_host::commands::{SyncOptions, SyncOutcome};
use north_extension_host::layout::InstanceRoot;
use north_extension_host::source::{GitRevision, RepositoryUrl};
use serde::Deserialize;
use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;

pub(super) type R<T = ()> = Result<T, Box<dyn Error>>;

pub(super) const NORTH_REV: &str = "d600709bff65a4af7e44c79303a97df1a047e426";
pub(super) const ICR_DIGEST: &str =
    "3b1d173f69c7b0300c45cecfe8cf10d5b5234d126eb8853f0fcf4ac5c1b054f9";
pub(super) const TOKEN: &str = "north-fixture-only-control-secret-00001";

#[derive(Deserialize)]
pub(super) struct ProviderRequest {
    pub(super) messages: Vec<ProviderMessage>,
}

#[derive(Deserialize)]
pub(super) struct ProviderMessage {
    pub(super) role: String,
    #[serde(default)]
    pub(super) content: Option<ProviderContent>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum ProviderContent {
    Text(String),
    Parts(Vec<ProviderContentPart>),
}

#[derive(Deserialize)]
pub(super) struct ProviderContentPart {
    #[serde(default)]
    pub(super) text: Option<String>,
}

impl ProviderMessage {
    pub(super) fn contains_text(&self, needle: &str) -> bool {
        match self.content.as_ref() {
            Some(ProviderContent::Text(s)) => s.contains(needle),
            Some(ProviderContent::Parts(parts)) => parts
                .iter()
                .any(|p| p.text.as_deref().is_some_and(|t| t.contains(needle))),
            None => false,
        }
    }
}

pub(super) struct Witness {
    child: Child,
    pub(super) address: SocketAddr,
    log: PathBuf,
}

impl Witness {
    pub(super) fn start(dir: &Path) -> R<Self> {
        let log = dir.join("requests.jsonl");
        let mut child = Command::new("python3")
            .args(["-u", "-c", include_str!("witness.py")])
            .arg(&log)
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().ok_or("witness stdout")?;
        let mut port = String::new();
        BufReader::new(stdout).read_line(&mut port)?;
        let address = format!("127.0.0.1:{}", port.trim()).parse()?;
        Ok(Self {
            child,
            address,
            log,
        })
    }

    pub(super) fn requests(&self) -> R<Vec<ProviderRequest>> {
        fs::read_to_string(&self.log)?
            .lines()
            .map(|line| serde_json::from_str(line).map_err(Into::into))
            .collect()
    }
}

impl Drop for Witness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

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
        if relative.is_absolute()
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(format!("unexpected tracked path {}", relative.display()).into());
        }
        let from = source.join(&relative);
        let to = target.join(&relative);
        let meta = fs::symlink_metadata(&from)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&from, &to)?;
    }
    Ok(())
}

fn overlay_uncommitted(source: &Path, target: &Path) -> R {
    let status = git(source, &["status", "--porcelain", "-z", "-uall"])?;
    for entry in status.split('\0') {
        if entry.len() < 4 {
            continue;
        }
        let rel = &entry[3..];
        let from = source.join(rel);
        if from.is_file() {
            let to = target.join(rel);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

pub(super) fn prepare_repository(dir: &Path) -> R<(PathBuf, String)> {
    let workspace = std::env::current_dir()?
        .canonicalize()?
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or("workspace root")?;
    let repo = dir.join("extensions-repo");
    copy_tracked_project(&workspace, &repo)?;
    overlay_uncommitted(&workspace, &repo)?;
    git(&repo, &["init", "--quiet"])?;
    git(
        &repo,
        &["config", "user.email", "north-test@example.invalid"],
    )?;
    git(&repo, &["config", "user.name", "North Test"])?;

    let unauth = repo.join("fixtures/consumers/example-unauth-ctx");
    write(
        &unauth.join("Cargo.toml"),
        "[package]\nname = \"example-unauth-ctx\"\nversion = \"0.1.0\"\nedition = \"2024\"\nrust-version = \"1.94\"\npublish = false\n\n[dependencies]\nasync-trait = { workspace = true }\nnorth-agent-loop = { path = \"../../../crates/north-agent-loop\", default-features = false }\nnorth-conversations = { path = \"../../../crates/north-conversations\", default-features = false }\nnorth-extension-api = { workspace = true }\nnorth-inference-api = { workspace = true }\ntokio-util = { workspace = true }\n",
    )?;
    write(
        &unauth.join("extension.toml"),
        "[extension]\nid = \"example.unauth-ctx\"\nname = \"Unauth Context Consumer\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\n\n[compatibility]\nextension_api = \"0.1.0\"\n\n[requires.\"north.agent-loop.context-manager\"]\nversion = \"0.1.0\"\ncardinality = \"exactly-one\"\n\n[requires.\"north.inference.catalog\"]\nversion = \"1.0.0\"\ncardinality = \"exactly-one\"\n",
    )?;
    write(
        &unauth.join("src/lib.rs"),
        include_str!("unauth_consumer.rs.txt"),
    )?;

    let cargo_toml = repo.join("Cargo.toml");
    let text = fs::read_to_string(&cargo_toml)?;
    let updated = text.replace(
        "\"crates/north-compaction\",",
        "\"crates/north-compaction\",\n    \"fixtures/consumers/example-unauth-ctx\",",
    );
    if updated == text {
        return Err("workspace members were not updated".into());
    }
    write(&cargo_toml, &updated)?;
    git(&repo, &["add", "-A"])?;
    git(
        &repo,
        &["commit", "--quiet", "-m", "compaction composed fixture"],
    )?;
    let rev = git(&repo, &["rev-parse", "HEAD"])?;
    Ok((repo, rev))
}

#[allow(
    clippy::disallowed_methods,
    reason = "locating Cargo's own package cache"
)]
pub(super) fn registry_of(cargo_lock: &Path) -> R<PathBuf> {
    let text = fs::read_to_string(cargo_lock)?;
    let rev = text
        .lines()
        .find_map(|line| {
            let src = line.strip_prefix("source = \"git+https://github.com/JeanVydes/ICR?rev=")?;
            src.split('#').next().map(str::to_owned)
        })
        .ok_or("ICR revision missing")?;
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
        .ok_or("cargo home")?;
    for repo in fs::read_dir(home.join("git").join("checkouts"))? {
        let repo = repo?;
        if !repo.file_name().to_string_lossy().starts_with("icr-") {
            continue;
        }
        for checkout in fs::read_dir(repo.path())? {
            let checkout = checkout?;
            let short = checkout.file_name().to_string_lossy().into_owned();
            let reg = checkout.path().join("registry");
            if rev.starts_with(&short) && reg.is_dir() {
                return Ok(reg);
            }
        }
    }
    Err(format!("missing ICR checkout for {rev}").into())
}

pub(super) fn sync(config: &Path) -> R<SyncOutcome> {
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
    Ok(north_extension_host::sync(config, &options)?)
}

pub(super) fn root(config: &Path) -> R<InstanceRoot> {
    let root = InstanceRoot::for_config(config)?;
    root.ensure_layout()?;
    Ok(root)
}
