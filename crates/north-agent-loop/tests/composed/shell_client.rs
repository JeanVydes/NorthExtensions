//! Typed RAEP wire client and setup helpers for composed `north-shell` witnesses.

use super::{config, icr, loop_setup, support};
use north_conversations::{
    ConversationId, ConversationStore, MessageEntry, PageLimit, ReadRequest, StorageConfig, Wait,
    storage::jsonl::JsonlStore,
};
use north_extension_api::ExtensionId;
use north_extension_host::{InstanceRoot, artifact, lockfile};
use raep_client::Client;
use raep_net::NetworkCarrier;
use raep_types::{
    Attachment, ContractVersion, Envelope, ExtensionName, Frame, FrameId, InvocationId,
    InvocationOutcome, InvokeRequest, OperationContractId, Request, ResourceRef, Response,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;
use support::{R, write};

/// Waits until the startup consumer's admitted turn has terminally settled.
///
/// The consumer writes `startup-settled.txt` only after `await_execution`
/// returns for its startup submission, which happens after the coordinator
/// clears the conversation's active execution. Observing a committed model
/// message alone is not sufficient: the active execution is released later,
/// during settlement/handoff, and authorized submissions are correctly
/// rejected with `Unauthorized` until then.
pub(super) async fn wait_for_startup_turn(instance: &InstanceRoot) -> R {
    let consumer = instance.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let marker = consumer.join("startup-settled.txt");
    for _ in 0..200 {
        if marker.is_file() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("startup consumer turn did not settle".into())
}

/// Waits until a shell completion note on `conversation` has been answered
/// by a model reply AND its notification turn has terminally settled.
///
/// The model-reply condition alone is an intermediate commit: the turn's
/// active execution is released later, during settlement/handoff, and an
/// authorized submission in between is correctly rejected. Notification
/// turns run with authority `None`, so RAEP-scoped queries cannot observe
/// their settlement; the loop-consumer fixture publishes the settled
/// `north.shell` note count (`note-settled.txt`) from its in-process view
/// of the same coordinator slot. This wait requires the settled count to
/// cover the note's ordinal among shell notes.
pub(super) async fn wait_for_shell_note(
    instance: &InstanceRoot,
    conversation: &str,
    needle: &str,
) -> R<bool> {
    let conv_dir = instance.extension_dir(&ExtensionId::new("north.conversations")?);
    let consumer = instance.extension_dir(&ExtensionId::new("example.loop-consumer")?);
    let settled_marker = consumer.join("note-settled.txt");
    let shell_ext =
        north_conversations::MessageProvenance::Extension(ExtensionId::new("north.shell")?);
    for _ in 0..200 {
        let entries = read_entries(&conv_dir, conversation)?;
        if let Some(pos) = entries
            .iter()
            .position(|e| e.provenance == shell_ext && e.message.text().contains(needle))
        {
            let ordinal = entries
                .iter()
                .take(pos.saturating_add(1))
                .filter(|e| e.provenance == shell_ext)
                .count();
            let settled = std::fs::read_to_string(&settled_marker)
                .ok()
                .and_then(|text| text.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let answered = entries
                .iter()
                .skip(pos.saturating_add(1))
                .any(|e| e.provenance == north_conversations::MessageProvenance::Model);
            if answered && settled >= ordinal {
                return Ok(true);
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(false)
}

pub(super) fn read_entries(root: &Path, conversation: &str) -> R<Vec<MessageEntry>> {
    let store = JsonlStore::open(root, StorageConfig::default())?;
    let wait = Wait::new(Duration::from_secs(5));
    let snapshot = store
        .head(ConversationId::from_str(conversation)?, &wait)?
        .ok_or("missing history")?;
    Ok(store
        .read(
            ReadRequest {
                snapshot,
                after: None,
                limit: PageLimit::new(256)?,
            },
            &wait,
        )?
        .entries)
}

#[derive(Serialize)]
struct ShellInvocation<'a, I> {
    attachment: &'a raep_types::AttachmentId,
    #[serde(rename = "invocation")]
    id: InvocationId,
    contract: OperationContractId,
    resource: ResourceRef,
    input: I,
}

#[derive(Serialize)]
#[serde(tag = "input", rename_all = "snake_case")]
pub(super) enum TerminalPayload<'a> {
    Text { text: &'a str },
}

#[derive(Serialize)]
pub(super) struct PtySizeWire {
    pub(super) rows: u16,
    pub(super) cols: u16,
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum ShellInput<'a> {
    List {
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    Status {
        job_id: &'a str,
    },
    Read {
        job_id: &'a str,
        cursor: u64,
        view: &'a str,
    },
    Write {
        job_id: &'a str,
        payload: TerminalPayload<'a>,
    },
    Resize {
        job_id: &'a str,
        size: PtySizeWire,
    },
    Interrupt {
        job_id: &'a str,
    },
    SendKey {
        job_id: &'a str,
        key: &'a str,
    },
    WaitOutput {
        job_id: &'a str,
        cursor: u64,
        timeout_ms: u64,
    },
    Wait {
        job_id: &'a str,
        timeout_ms: u64,
    },
    Detach {
        job_id: &'a str,
    },
    Cancel {
        job_id: &'a str,
    },
}

#[derive(Deserialize)]
pub(super) struct JobSummaryWire {
    pub(super) job_id: String,
    pub(super) phase: String,
    #[serde(default)]
    pub(super) mode: String,
    #[serde(default)]
    pub(super) detached: bool,
}

#[derive(Deserialize)]
#[serde(tag = "view", rename_all = "snake_case")]
pub(super) enum ProjectionWire {
    Text {
        text: String,
        next_cursor: u64,
    },
    Screen {
        contents: String,
        rows: u16,
        cols: u16,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum JobResponseWire {
    Job(JobSummaryWire),
    Projection { projection: ProjectionWire },
    WaitOutput { ready: bool, cursor: u64 },
    Control { job_id: String },
    Detach { outcome: String },
    Cancel { outcome: String },
    List { jobs: Vec<JobSummaryWire> },
}

pub(super) async fn exchange(client: &mut Client<NetworkCarrier>, request: Request) -> R<Response> {
    let id = client
        .send(Envelope::new(FrameId::generate(), 0, (), request))
        .await?;
    let Frame::Response(reply) = client.receive().await?.ok_or("missing reply")?.frame else {
        return Err("unexpected event".into());
    };
    assert_eq!(id, reply.header.metadata.request);
    Ok(reply.message)
}

pub(super) async fn call_shell_op_with_id(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    id: InvocationId,
    op_name: &str,
    resource: ResourceRef,
    input: ShellInput<'_>,
) -> R<Response> {
    let invocation = ShellInvocation {
        attachment: &binding.attachment,
        id,
        contract: OperationContractId {
            name: ExtensionName::new(op_name)?,
            version: ContractVersion::new("0.1.0")?,
        },
        resource,
        input,
    };
    let request: InvokeRequest = serde_json::from_slice(&serde_json::to_vec(&invocation)?)?;
    exchange(client, Request::Invoke(request)).await
}

pub(super) async fn call_shell_op(
    client: &mut Client<NetworkCarrier>,
    binding: &Attachment,
    op_name: &str,
    resource: ResourceRef,
    input: ShellInput<'_>,
) -> R<Response> {
    call_shell_op_with_id(
        client,
        binding,
        InvocationId::generate(),
        op_name,
        resource,
        input,
    )
    .await
}

pub(super) fn decode_response(response: Response) -> R<JobResponseWire> {
    match response {
        Response::Invoked(InvocationOutcome::Returned(value)) => {
            Ok(JobResponseWire::deserialize(value)?)
        }
        other => Err(format!("expected returned shell op, got {other:?}").into()),
    }
}

pub(super) fn install_shell_daemon(
    repo: &Path,
    rev: &str,
    instance: &InstanceRoot,
    config_path: &Path,
    witness: &loop_setup::Witness,
) -> R {
    config::write_loop_config(config_path, repo, rev)?;
    let mut cfg = std::fs::read_to_string(config_path)?;
    write!(
        cfg,
        "\n[extensions.shell]\ngit = \"file://{}\"\nrev = \"{rev}\"\npackage = \"north-shell\"\n",
        repo.display()
    )?;
    write(config_path, &cfg)?;
    let loop_dir = instance.extension_dir(&ExtensionId::new("north.agent-loop")?);
    write(
        &loop_dir.join("config.toml"),
        "[authority]\ninteractive_extensions = [\"example.loop-consumer\"]\n\
         [[authority.external_inputs]]\nextension = \"north.shell\"\n\
         all_conversations = true\n",
    )?;
    let shell_dir = instance.extension_dir(&ExtensionId::new("north.shell")?);
    write(&shell_dir.join("config.toml"), "[pty]\nenabled = true\n")?;
    let agents = instance.extension_dir(&ExtensionId::new("north.agents")?);
    write(&agents.join("config.toml"), "default = \"shared\"\n")?;
    write(
        &agents.join("agents/shared.toml"),
        "id = \"shared\"\nname = \"Shared\"\n[instructions]\ntext = \"Use the shell tool.\"\n\
         [[tools.include]]\nextension = \"north.shell\"\ngroup = \"shell\"\n",
    )?;
    support::sync(config_path)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let registry = icr::registry_of(&artifact::cargo_lock_path_for(
        instance,
        lock.composition(),
        digest,
    ))?;
    loop_setup::provider_config(config_path, &registry, witness.address)
}
