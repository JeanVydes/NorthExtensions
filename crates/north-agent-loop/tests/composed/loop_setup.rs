//! Composed loop fixture and local HTTP witness.
use super::{config, icr, support};
use north_extension_host::{artifact, lockfile};
use serde::Deserialize;
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use support::{R, write};

#[derive(Deserialize)]
pub(super) struct ProviderRequest {
    pub(super) model: String,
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
    pub(super) fn text(&self) -> Option<&str> {
        match self.content.as_ref()? {
            ProviderContent::Text(text) => Some(text.as_str()),
            ProviderContent::Parts(parts) => parts.iter().find_map(|p| p.text.as_deref()),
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
        std::fs::read_to_string(&self.log)?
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

fn append(path: &Path, text: &str) -> R {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())?;
    Ok(())
}

fn install_providers(path: &Path, repo: &Path, rev: &str) -> R {
    for (alias, package) in [
        ("provider-a", "example-tool-provider-a"),
        ("provider-b", "example-tool-provider-b"),
    ] {
        append(
            path,
            &format!(
                "\n[extensions.{alias}]\ngit = \"file://{}\"\nrev = \"{rev}\"\npackage = \"{package}\"\n",
                repo.display()
            ),
        )?;
    }
    Ok(())
}

pub(super) fn provider_config(path: &Path, registry: &Path, witness: SocketAddr) -> R {
    append(
        path,
        &format!(
            r#"
[daemon.text]
binding = "primary"
[daemon.text.descriptor]
id = "north"
name = "North"
description = "Fixture session"
resources = []

[inference]
default_binding = "primary"

[provider]
registry = {{ path = "{}", digest = "{}" }}
activation_limit = 4

[provider.deployments.upstream]
service = "https://api.openai.com/v1"
proxy = "http://{witness}/v1"
authority = "local-ci"
authentication = {{ scheme = "bearer" }}
credential_env = "OPENAI_API_KEY"

[provider.bindings.primary]
deployment = "upstream"
declared = {{ provider = "local-ci", wire = "openai.chat", model = "fixture-chat", route = "v1/chat/completions", capabilities = {{ modalities = {{ input = {{ text = {{}} }}, output = ["text"] }}, tool_kinds = ["function"] }} }}

[extension_grants."north.agent-loop"]
bindings = ["primary"]
"#,
            registry.display(),
            icr::ICR_DIGEST
        ),
    )
}

pub(super) fn prepare() -> R<(
    tempfile::TempDir,
    PathBuf,
    Witness,
    north_extension_host::InstanceRoot,
    PathBuf,
    PathBuf,
)> {
    let (temp, dir) = support::private_tempdir()?;
    let witness = Witness::start(&dir)?;
    let (repo, rev) = support::prepare_loop_repository(&dir)?;
    let config_path = dir.join("north.toml");
    config::write_loop_config(&config_path, &repo, &rev)?;
    install_providers(&config_path, &repo, &rev)?;
    append(
        &config_path,
        &format!(
            "\n[extensions.shell]\ngit = \"file://{}\"\nrev = \"{rev}\"\npackage = \"north-shell\"\n",
            repo.display()
        ),
    )?;
    let instance = support::root(&config_path)?;
    let agents = instance.extension_dir(&north_extension_api::ExtensionId::new("north.agents")?);
    write(&agents.join("config.toml"), "default = \"shared\"\n")?;
    write(
        &agents.join("agents/shared.toml"),
        r#"id = "shared"
name = "Shared"
[instructions]
text = "Use the search tool."
[[tools.include]]
extension = "example.tool-provider-a"
[[tools.include]]
extension = "example.tool-provider-b"
"#,
    )?;
    support::sync(&config_path)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let executable = artifact::path_for(&instance, lock.composition(), digest);
    let registry = icr::registry_of(&artifact::cargo_lock_path_for(
        &instance,
        lock.composition(),
        digest,
    ))?;
    provider_config(&config_path, &registry, witness.address)?;
    Ok((temp, dir, witness, instance, executable, config_path))
}
