//! Configuration helpers and typed RAEP DTOs for the full production composition.
use super::shell_client;
use super::support::{R, TOKEN, write};
use north_domain::{
    AttachAccess, AttachRequest, Attachment, ClientId, ContractVersion, DiscoverRequest,
    ExtensionName, InvocationId, InvocationOutcome, InvokeRequest, Negotiate, OperationContractId,
    Request, ResourceRef, Response, SessionTarget,
};
use north_domain::{Domain, NorthDomain, NorthSessionTarget};
use north_extension_api::ExtensionId;
use north_extension_host::InstanceRoot;
use raep_client::Client;
use raep_net::{Endpoint, NetworkCarrier};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;

pub(super) async fn connect(
    address: std::net::SocketAddr,
) -> R<Client<NorthDomain, NetworkCarrier<NorthDomain>>> {
    connect_with_token(address, TOKEN).await
}

pub(super) async fn connect_with_token(
    address: std::net::SocketAddr,
    token: &str,
) -> R<Client<NorthDomain, NetworkCarrier<NorthDomain>>> {
    let endpoint = Endpoint::new(&format!("http://{address}"), token)?;
    let offer = Negotiate {
        client: ClientId::generate(),
        domain: NorthDomain::identity()?,
        capabilities: vec![],
    };
    Ok(Client::connect(endpoint.websocket::<NorthDomain>().await?, offer, 16).await?)
}

pub(super) async fn attach(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
) -> R<Attachment> {
    let Response::Discovery(catalog) =
        shell_client::exchange(client, Request::Discover(DiscoverRequest {})).await?
    else {
        return Err("missing discovery".into());
    };
    let agent = catalog.agents.first().ok_or("missing session agent")?;
    let response = shell_client::exchange(
        client,
        Request::Attach(AttachRequest {
            target: SessionTarget::Create(NorthSessionTarget::Agent(agent.agent.id.clone())),
            access: AttachAccess::AcquireController,
            invocation: InvocationId::generate(),
            after: None,
        }),
    )
    .await?;
    match response {
        Response::Attached(binding) => Ok(binding),
        other => Err(format!("attachment rejected: {other:?}").into()),
    }
}

fn append(path: &Path, text: &str) -> R {
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())?;
    Ok(())
}

pub(super) fn base_config(path: &Path, repo: &Path, rev: &str) -> R {
    let mut extensions = String::new();
    for (alias, package) in [
        ("conversations", "north-conversations-jsonl"),
        ("filesystem", "north-filesystem"),
        ("shell", "north-shell"),
        ("compaction", "north-compaction"),
        ("agent-loop", "north-agent-loop"),
    ] {
        write!(
            extensions,
            "\n[extensions.{alias}]\ngit = \"file://{}\"\nrev = \"{rev}\"\npackage = \"{package}\"\n",
            repo.display()
        )?;
    }
    write(
        path,
        &format!(
            r#"[daemon]
listen = "127.0.0.1:0"
principal = "test-owner"
scope = "test"

[supervisor]
parallelism = 4
recovery_bound = 16

[agents]
directory = "{agents}"
{extensions}"#,
            agents = path
                .parent()
                .map_or_else(|| std::path::PathBuf::from("agents"), |p| p.join("agents"))
                .display()
        ),
    )
}

pub(super) fn extension_configs(instance: &InstanceRoot, dir: &Path) -> R {
    let agents = dir.join("agents");
    write(&agents.join("config.toml"), "default = \"developer\"\n")?;
    write(
        &agents.join("agents/developer.toml"),
        "id = \"developer\"\nname = \"Developer\"\n[instructions]\ntext = \"DEVELOPER_SENTINEL Use the filesystem and shell tools.\"\n[[tools.include]]\nextension = \"north.filesystem\"\n[[tools.include]]\nextension = \"north.shell\"\n",
    )?;
    write(
        &agents.join("agents/reviewer.toml"),
        "id = \"reviewer\"\nname = \"Reviewer\"\n[instructions]\ntext = \"REVIEWER_SENTINEL Review changes concisely.\"\n",
    )?;
    let filesystem = instance.extension_dir(&ExtensionId::new("north.filesystem")?);
    write(
        &filesystem.join("config.toml"),
        &format!("search_root = \"{}\"\n", dir.join("workspace").display()),
    )?;
    let shell = instance.extension_dir(&ExtensionId::new("north.shell")?);
    write(&shell.join("config.toml"), "[pty]\nenabled = true\n")?;
    let loop_dir = instance.extension_dir(&ExtensionId::new("north.agent-loop")?);
    write(
        &loop_dir.join("config.toml"),
        "[authority]\ninteractive_extensions = []\n[[authority.external_inputs]]\nextension = \"north.shell\"\nall_conversations = true\n",
    )?;
    let compaction = instance.extension_dir(&ExtensionId::new("north.compaction")?);
    write(
        &compaction.join("config.toml"),
        "[compaction]\nenabled = true\nstrategy = \"boundary\"\nkeep_recent_messages = 2\n\n[compaction.budget]\nhost_context_ceiling = 65536\n\n[compaction.authority]\nallow_all_conversations = true\nallow_global_status = true\n",
    )?;
    Ok(())
}

pub(super) fn append_provider(
    config_path: &Path,
    registry: &Path,
    witness: std::net::SocketAddr,
) -> R {
    super::loop_setup::provider_config(config_path, registry, witness)?;
    append(
        config_path,
        "\n[extension_grants.\"north.compaction\"]\nbindings = [\"primary\"]\n",
    )
}

#[derive(Serialize)]
struct Invocation<'a, I> {
    attachment: &'a north_domain::AttachmentId,
    #[serde(rename = "invocation")]
    id: InvocationId,
    contract: OperationContractId,
    resource: ResourceRef,
    input: I,
}

pub(super) async fn invoke<I: Serialize>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    name: &str,
    version: &str,
    input: I,
) -> R<Response> {
    invoke_with(
        client,
        binding,
        name,
        version,
        InvocationId::generate(),
        input,
    )
    .await
}

pub(super) async fn invoke_with<I: Serialize>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    name: &str,
    version: &str,
    invocation: InvocationId,
    input: I,
) -> R<Response> {
    let invocation = Invocation {
        attachment: &binding.attachment,
        id: invocation,
        contract: OperationContractId {
            name: ExtensionName::new(name)?,
            version: ContractVersion::new(version)?,
        },
        resource: ResourceRef::Session(binding.session.clone()),
        input,
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&invocation)?)?;
    shell_client::exchange(client, Request::Invoke(request)).await
}

pub(super) async fn returned_with<T: for<'de> Deserialize<'de>>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    name: &str,
    version: &str,
    invocation: InvocationId,
    input: impl Serialize,
) -> R<T> {
    match invoke_with(client, binding, name, version, invocation, input).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => Ok(T::deserialize(value)?),
        other => Err(format!("expected returned {name}, got {other:?}").into()),
    }
}

pub(super) async fn returned<T: for<'de> Deserialize<'de>>(
    client: &mut Client<NorthDomain, NetworkCarrier<NorthDomain>>,
    binding: &Attachment,
    name: &str,
    version: &str,
    input: impl Serialize,
) -> R<T> {
    match invoke(client, binding, name, version, input).await? {
        Response::Invoked(InvocationOutcome::Returned(value)) => Ok(T::deserialize(value)?),
        other => Err(format!("expected returned {name}, got {other:?}").into()),
    }
}

#[derive(Serialize)]
pub(super) struct RunInput<'a> {
    pub(super) action: &'static str,
    pub(super) conversation: &'a str,
    pub(super) task: &'a str,
}
#[derive(Deserialize)]
pub(super) struct Outcome {
    pub(super) termination: String,
    pub(super) inferences: u32,
    pub(super) tool_calls: u32,
}
#[derive(Serialize)]
pub(super) struct ShellListInput {
    pub(super) action: &'static str,
    pub(super) limit: usize,
}
#[derive(Deserialize)]
pub(super) struct ShellList {
    pub(super) kind: String,
    pub(super) jobs: Vec<ShellJob>,
}
#[derive(Deserialize)]
pub(super) struct ShellJob {}
#[derive(Serialize)]
pub(super) struct CompactInput<'a> {
    pub(super) conversation: &'a str,
}
#[derive(Deserialize, Debug)]
pub(super) struct CompactOutput {
    pub(super) status: String,
}
#[derive(Deserialize)]
pub(super) struct CompactionStatus {
    pub(super) compactions_applied: u64,
}
#[derive(Serialize)]
pub(super) struct Empty {}
