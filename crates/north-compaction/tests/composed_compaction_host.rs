//! Real composed-daemon witness wiring `north-compaction`, `north-agent-loop`,
//! `north-conversations`, `north-agents`, an unauthorized context-manager
//! consumer fixture, and a real RAEP WebSocket client (`C9-W10`, `C9-W24`,
//! `C9-W25`, `C9-W29`).

#[path = "composed/client.rs"]
mod client;
#[path = "composed/daemon.rs"]
mod daemon;
#[path = "composed/support.rs"]
mod support;

use north_conversations::{
    ConversationId, ConversationStore, PageLimit, ReadRequest, StorageBackend, StorageConfig, Wait,
    storage::jsonl::JsonlStore,
};
use north_extension_api::ExtensionId;
use north_extension_host::commands::SyncOutcome;
use north_extension_host::{InstanceRoot, artifact, lockfile};
use raep_types::Response;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::time::Duration;
use support::{
    ICR_DIGEST, R, Witness, prepare_repository, private_tempdir, registry_of, root, sync, write,
};

fn base_config(path: &Path, repo: &Path, rev: &str) -> R {
    write(
        path,
        &format!(
            r#"[daemon]
listen = "127.0.0.1:0"
principal = "test-owner"
scope = "test"

[supervisor]
parallelism = 2
recovery_bound = 8

[extensions.agents]
git = "file://{repo}"
rev = "{rev}"
package = "north-agents"

[extensions.conversations]
git = "file://{repo}"
rev = "{rev}"
package = "north-conversations"

[extensions.agent-loop]
git = "file://{repo}"
rev = "{rev}"
package = "north-agent-loop"

[extensions.compaction]
git = "file://{repo}"
rev = "{rev}"
package = "north-compaction"

[extensions.unauth-ctx]
git = "file://{repo}"
rev = "{rev}"
package = "example-unauth-ctx"
"#,
            repo = repo.display(),
        ),
    )
}

fn append_provider(path: &Path, registry: &Path, witness: std::net::SocketAddr) -> R {
    use std::io::Write as _;
    let text = format!(
        r#"
[daemon.text]
binding = "primary"
[daemon.text.descriptor]
id = "north"
name = "North"
description = "Compaction witness session"
resources = []

[inference]
default_binding = "primary"

[provider]
registry = {{ path = "{reg}", digest = "{ICR_DIGEST}" }}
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

[extension_grants."north.compaction"]
bindings = ["primary"]

[extension_grants."example.unauth-ctx"]
bindings = ["primary"]
"#,
        reg = registry.display(),
    );
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())?;
    Ok(())
}

fn configure_extensions(instance: &InstanceRoot, conv_auth: ConversationId) -> R {
    let agents = instance.extension_dir(&ExtensionId::new("north.agents")?);
    write(&agents.join("config.toml"), "default = \"shared\"\n")?;
    write(
        &agents.join("agents/shared.toml"),
        "id = \"shared\"\nname = \"Shared\"\n[instructions]\ntext = \"Be concise.\"\n",
    )?;
    let compaction = instance.extension_dir(&ExtensionId::new("north.compaction")?);
    write(
        &compaction.join("config.toml"),
        &format!(
            r#"[compaction]
enabled = true
strategy = "boundary"
keep_recent_messages = 2

[compaction.boundary]
trigger_at = 0.05

[compaction.budget]
host_context_ceiling = 2048
default_output_reserve = 64
conservative_bytes_per_token = 1
max_summary_ratio_bps = 9500

[compaction.authority]
allow_all_conversations = false
conversations = ["{conv_auth}"]
allow_global_status = false
"#
        ),
    )?;
    Ok(())
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "sequential real-daemon witness sharing one built northd artifact"
)]
async fn composed_compaction_enforces_authority_compacts_via_raep_and_reconnects() -> R {
    let (_tmp, dir) = private_tempdir()?;
    let witness = Witness::start(&dir)?;
    let (repo, rev) = prepare_repository(&dir)?;
    let config_path = dir.join("north.toml");
    base_config(&config_path, &repo, &rev)?;
    assert!(matches!(sync(&config_path)?, SyncOutcome::Built { .. }));
    let instance = root(&config_path)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let executable = artifact::path_for(&instance, lock.composition(), digest);
    let registry = registry_of(&artifact::cargo_lock_path_for(
        &instance,
        lock.composition(),
        digest,
    ))?;
    let conv_auth = ConversationId::generate();
    let (conv_auth_s, conv_denied_s) = (
        conv_auth.to_string(),
        ConversationId::generate().to_string(),
    );
    configure_extensions(&instance, conv_auth)?;
    daemon::seed_conversation(&instance, conv_auth)?;
    append_provider(&config_path, &registry, witness.address)?;
    let mut northd = daemon::spawn(&executable, &config_path)?;
    let addr = northd.ready_address()?;
    let marker = std::fs::read_to_string(
        instance
            .extension_dir(&ExtensionId::new("example.unauth-ctx")?)
            .join("marker.txt"),
    )?;
    assert_eq!(marker, "denied");

    let mut c1 = client::connect(addr).await?;
    let b1 = client::attach(&mut c1).await?;

    let denied_compact = client::compact_raw(&mut c1, &b1, &conv_denied_s).await?;
    assert!(
        matches!(&denied_compact, Response::Rejected(e) if matches!(e.code, raep_types::ErrorCode::Standard(raep_types::StandardErrorCode::Forbidden))),
        "expected Forbidden for compact, got {denied_compact:?}"
    );
    let denied_status = client::status_raw(&mut c1, &b1).await?;
    assert!(
        matches!(&denied_status, Response::Rejected(e) if matches!(e.code, raep_types::ErrorCode::Standard(raep_types::StandardErrorCode::Forbidden))),
        "expected Forbidden for status, got {denied_status:?}"
    );

    // Seed enough history on conv_auth via real AgentLoop turns so boundary
    // compaction triggers and produces separate compaction_usage + ContextCompacted (C9-W25).
    let long_pad = "engineering context ".repeat(20);
    let mut compacted_exec = None;
    for turn in 0..4 {
        let prompt = format!("turn-{turn} {long_pad}");
        let out = client::run_turn(&mut c1, &b1, &conv_auth_s, &prompt).await?;
        assert_eq!(out.termination, "completed");
        if let Some(cu) = &out.compaction_usage {
            assert_eq!(cu.input_tokens, Some(77));
            assert_eq!(cu.output_tokens, Some(13));
            compacted_exec = Some(out.execution);
        }
    }
    let compacted_exec = compacted_exec.ok_or("expected boundary compaction during turns")?;
    let obs1 = client::observe(&mut c1, &b1, &compacted_exec).await?;
    assert!(
        obs1.events.iter().any(|e| e.event == "context-compacted"),
        "expected context-compacted event in observe"
    );

    // C9-W10 (RAEP): explicit manual compaction via `north.compaction.compact`.
    let extra = format!("extra-wave {}", "detail ".repeat(40));
    let _ = client::run_turn(&mut c1, &b1, &conv_auth_s, &extra).await?;
    let manual = client::parse_compact(client::compact_raw(&mut c1, &b1, &conv_auth_s).await?)?;
    let client::CompactOutputDto::Applied {
        from_segment,
        to_segment,
        covered_prefix_len,
    } = manual
    else {
        return Err("expected Applied manual compaction on idle conversation".into());
    };
    assert_ne!(from_segment, to_segment);
    assert!(covered_prefix_len >= 1);

    // C9-W29: disconnect client 1, reconnect fresh client 2, verify observation and continuity.
    c1.shutdown().await?;
    let mut c2 = client::connect(addr).await?;
    let b2 = client::attach(&mut c2).await?;
    let obs2 = client::observe(&mut c2, &b2, &compacted_exec).await?;
    assert!(
        obs2.events.iter().any(|e| e.event == "context-compacted"),
        "expected context-compacted after reconnect"
    );
    let follow = client::run_turn(&mut c2, &b2, &conv_auth_s, "after reconnect").await?;
    assert_eq!(follow.termination, "completed");
    c2.shutdown().await?;

    let reqs = witness.requests()?;
    assert!(
        reqs.iter().any(|r| r
            .messages
            .iter()
            .any(|m| m.role == "system" && m.contains_text("<conversation_history>"))),
        "expected real compaction inference request"
    );
    let last_req = reqs.last().ok_or("missing last request")?;
    assert!(
        last_req
            .messages
            .iter()
            .any(|m| m.contains_text("Compact summary:")),
        "follow-up turn did not carry compacted summary"
    );

    let status = northd.terminate()?;
    assert!(status.success(), "daemon exit status: {status}");

    // Verify persisted JSONL segment carries MessageProvenance::Extension("north.compaction").
    let store = JsonlStore::open(
        &instance.extension_dir(&ExtensionId::new("north.conversations")?),
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
        },
    )?;
    let wait = Wait::new(Duration::from_secs(5));
    let head = store.head(conv_auth, &wait)?.ok_or("head missing")?;
    let page = store.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(
        page.entries[0].provenance,
        north_conversations::MessageProvenance::Extension(ExtensionId::new("north.compaction")?)
    );
    Ok(())
}
