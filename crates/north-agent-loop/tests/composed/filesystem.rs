//! Public filesystem contributions through a generated host, HTTP SSE and RAEP.
use super::{
    artifact_of, config, daemon, icr, loop_client, loop_e2e, loop_setup, plugin_dir, support,
};
use north_extension_host::{InstanceRoot, artifact, lockfile};
use std::fmt::Write as _;
use std::path::Path;
use support::{R, write};

fn install(
    repo: &Path,
    rev: &str,
    instance: &InstanceRoot,
    config_path: &Path,
    witness: &loop_setup::Witness,
) -> R {
    config::write_loop_config(config_path, repo, rev)?;
    let mut config = std::fs::read_to_string(config_path)?;
    write!(
        config,
        r#"
[extensions.filesystem]
git = "file://{}"
rev = "{rev}"
package = "north-filesystem"
"#,
        repo.display()
    )?;
    write(config_path, &config)?;
    config::install_agent(
        config_path,
        "shared",
        r#"id = "shared"
name = "Shared"
[instructions]
text = "Update the file and find it."
[[tools.include]]
extension = "north.filesystem"
group = "filesystem"
"#,
    )?;
    support::sync(config_path)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let registry = icr::registry_of(&artifact::cargo_lock_path_for(
        instance,
        lock.composition(),
        lock.artifact().ok_or("artifact")?.digest(),
    ))?;
    loop_setup::provider_config(config_path, &registry, witness.address)
}

fn history(instance: &InstanceRoot, conversation: &str) -> R {
    let entries = loop_e2e::entries(&plugin_dir(instance, "north.conversations")?, conversation)?;
    assert_eq!(entries.len(), 10);
    assert_eq!(
        entries.first().ok_or("user entry")?.provenance,
        north_conversations::MessageProvenance::User
    );
    for index in [1, 3, 5, 7, 9] {
        assert_eq!(
            entries.get(index).ok_or("model entry")?.provenance,
            north_conversations::MessageProvenance::Model
        );
    }
    let fs_ext = north_extension_api::ExtensionId::new("north.filesystem")?;
    for index in [2, 4, 6, 8] {
        assert_eq!(
            entries.get(index).ok_or("tool entry")?.provenance,
            north_conversations::MessageProvenance::Extension {
                extension: fs_ext.clone(),
                visibility: north_conversations::ExtensionVisibility::Internal
            }
        );
    }
    let calls = entries
        .iter()
        .flat_map(|e| e.message.tool_calls())
        .collect::<Vec<_>>();
    let results = entries
        .iter()
        .flat_map(|e| &e.message.parts)
        .filter_map(|part| match part {
            norte_core::Part::ToolResult(result) => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 4);
    assert_eq!(results.len(), 4);
    for ((call, result), name) in calls
        .iter()
        .zip(results)
        .zip(["write", "read", "edit", "search"])
    {
        assert_eq!(call.name.as_str(), name);
        assert_eq!(call.call_id, result.call_id);
        assert!(!result.is_error, "{name} failed");
        assert!(
            entries
                .iter()
                .flat_map(|e| e.evidence.disclosures.iter())
                .any(|d| {
                    d.call == call.call_id
                        && d.tool.as_ref().is_some_and(|id| {
                            id.extension.as_str() == "north.filesystem" && id.name == call.name
                        })
                })
        );
    }
    Ok(())
}

pub(super) async fn enable_and_run(
    dir: &Path,
    repo: &Path,
    rev: &str,
    instance: &InstanceRoot,
    config: &Path,
) -> R {
    let witness = loop_setup::Witness::start(dir)?;
    let workspace = dir.join("workspace");
    write(&workspace.join("other.txt"), "unrelated")?;
    install(repo, rev, instance, config, &witness)?;
    let executable = artifact_of(instance)?;
    let settings = plugin_dir(instance, "north.filesystem")?.join("config.toml");
    write(&settings, "unsupported = true")?;
    assert!(daemon::spawn(&executable, config)?.ready_address().is_err());
    std::fs::remove_file(&settings)?;
    let mut defaults = daemon::spawn(&executable, config)?;
    defaults.wait_ready()?;
    assert!(defaults.terminate()?.success());
    write(
        &settings,
        &format!("search_root = \"{}\"", workspace.display()),
    )?;
    let consumer = plugin_dir(instance, "example.loop-consumer")?;
    std::fs::remove_file(consumer.join("filesystem.txt"))?;
    let mut process = daemon::spawn(&executable, config)?;
    let address = process.ready_address()?;
    assert_eq!(
        std::fs::read_to_string(consumer.join("filesystem.txt"))?,
        "installed"
    );
    let conversation = std::fs::read_to_string(consumer.join("conversation.txt"))?;
    let mut client = loop_client::connect(address).await?;
    let binding = loop_client::attach(&mut client).await?;
    let outcome = loop_client::invoke(&mut client, &binding, &conversation, "update state").await?;
    assert_eq!(outcome.termination, "completed");
    assert_eq!((outcome.inferences, outcome.tool_calls), (5, 4));
    client.shutdown().await?;
    assert!(process.terminate()?.success());
    assert_eq!(
        std::fs::read_to_string(workspace.join("state.txt"))?,
        "phase beta\n"
    );
    history(instance, &conversation)?;
    verify_responses(&witness)
}

fn verify_responses(witness: &loop_setup::Witness) -> R {
    let requests = witness.requests()?;
    let [_, _, read, _, search] = requests.as_slice() else {
        return Err("expected five requests".into());
    };
    let tool_text = |request: &loop_setup::ProviderRequest| {
        request
            .messages
            .last()
            .filter(|m| m.role == "tool")
            .and_then(|m| m.text().map(str::to_owned))
    };
    assert!(tool_text(read).is_some_and(|text| text.contains("phase alpha")));
    let output: norte_tools::SearchOutput =
        serde_json::from_str(&tool_text(search).ok_or("search result")?)?;
    assert_eq!(
        output.matches,
        vec![norte_tools::SearchMatch {
            path: "state.txt".into(),
            line: Some(1)
        }]
    );
    Ok(())
}
