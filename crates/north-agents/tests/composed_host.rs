//! Real composed host: Git synchronization, generated build, daemon
//! readiness, one shared Agents registry, per-consumer authority and clean
//! shutdown, including operation without Agents.

#![cfg(feature = "native")]

#[path = "composed/config.rs"]
mod config;
#[path = "composed/daemon.rs"]
mod daemon;
#[path = "composed/filesystem.rs"]
mod filesystem;
#[path = "composed/fixtures.rs"]
mod fixtures;
#[path = "composed/icr.rs"]
mod icr;
#[path = "composed/loop_client.rs"]
mod loop_client;
#[path = "composed/loop_e2e.rs"]
mod loop_e2e;
#[path = "composed/loop_setup.rs"]
mod loop_setup;
#[path = "composed/support.rs"]
mod support;

use config::{write_config, write_loop_config, write_loop_service_config, write_service_config};
use daemon::spawn;
use north_extension_api::ExtensionId;
use north_extension_host::commands::SyncOutcome;
use north_extension_host::error::{GraphError, HostError};
use north_extension_host::{InstanceRoot, artifact, lockfile};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use support::{R, prepare_repository, private_tempdir, root, sync, write};

fn read_at(path: &Path) -> R<String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()).into())
}

fn artifact_of(root: &InstanceRoot) -> R<PathBuf> {
    let lock = lockfile::load(&root.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    Ok(artifact::path_for(root, lock.composition(), digest))
}

fn plugin_dir(root: &InstanceRoot, id: &str) -> R<PathBuf> {
    Ok(root.extension_dir(&ExtensionId::from_str(id)?))
}

fn write_agents_config(root: &InstanceRoot) -> R {
    let directory = plugin_dir(root, "north.agents")?;
    write(&directory.join("config.toml"), "default = \"shared\"\n")?;
    write(
        &directory.join("agents/shared.toml"),
        "id = \"shared\"\nname = \"Shared\"\n[instructions]\ntext = \"Shared fixture instructions.\"\n[[tools.include]]\nextension = \"example.tool-provider-a\"\n",
    )?;
    write(
        &directory.join("prompts/second.md"),
        "Second fixture instructions.\n",
    )?;
    write(
        &directory.join("agents/second.toml"),
        "id = \"second\"\nname = \"Second\"\n[instructions]\nfile = \"prompts/second.md\"\n[model]\nbinding = \"secondary\"\n[[tools.include]]\nextension = \"example.tool-provider-b\"\n",
    )?;
    Ok(())
}

fn instance_line(text: &str) -> String {
    text.lines()
        .find_map(|line| line.strip_prefix("instance=").map(str::to_owned))
        .unwrap_or_default()
}

fn run_once(artifact: &Path, config: &Path) -> R {
    let mut daemon = spawn(artifact, config)?;
    daemon.wait_ready()?;
    let status = daemon.terminate()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("composed daemon exited with {status}").into())
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one sequential acceptance scenario shares the composed builds"
)]
fn composed_agents_registry_and_consumer_resolution() -> R {
    let (_tmp, dir) = private_tempdir()?;
    let (repo, rev) = prepare_repository(&dir)?;
    let config_path = dir.join("north.toml");
    write_config(&config_path, &repo, &rev, false, false, "agents")?;
    let root = root(&config_path)?;
    write_agents_config(&root)?;

    // Real Git resolution, generated composition and compilation.
    let outcome = sync(&config_path)?;
    assert!(matches!(outcome, SyncOutcome::Built { .. }));
    let lock = lockfile::load(&root.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let artifact = artifact::path_for(&root, lock.composition(), digest);
    let registry = icr::registry_of(&artifact::cargo_lock_path_for(
        &root,
        lock.composition(),
        digest,
    ))?;
    write_service_config(&config_path, &repo, &rev, &registry)?;

    // One Agents instance shared by two consumers with different grants.
    run_once(&artifact, &config_path)?;
    let consumer_a = plugin_dir(&root, "example.agents-consumer-a")?;
    let consumer_b = plugin_dir(&root, "example.agents-consumer-b")?;
    let result_a = read_at(&consumer_a.join("result.txt"))?;
    let result_b = read_at(&consumer_b.join("result.txt"))?;
    assert!(
        result_a
            .contains("shared=ok:primary:acme/edge:family/model-a:search@example.tool-provider-a"),
        "{result_a}"
    );
    assert!(result_a.contains("second=err:ModelSelection"), "{result_a}");
    assert!(
        result_b.contains("shared=err:MissingDefaultBinding"),
        "{result_b}"
    );
    assert!(
        result_b
            .contains("second=ok:secondary:acme/edge:family/model-b:web@example.tool-provider-b"),
        "{result_b}"
    );
    assert_ne!(instance_line(&result_a), "");
    assert_eq!(
        instance_line(&result_a),
        instance_line(&result_b),
        "both consumers must receive the same registry instance"
    );

    // A consumer requiring Agents while it is disabled fails before startup.
    write_config(&config_path, &repo, &rev, true, false, "agents")?;
    let error = sync(&config_path);
    let is_missing = error.as_ref().err().is_some_and(|error| {
        error.downcast_ref::<HostError>().is_some_and(|host| {
            matches!(host, HostError::Graph(GraphError::MissingDependency { .. }))
        })
    });
    assert!(is_missing, "{error:?}");

    // North works without Agents, and disabling preserves its configuration.
    write_config(&config_path, &repo, &rev, true, true, "agents")?;
    assert!(matches!(sync(&config_path)?, SyncOutcome::Built { .. }));
    let without = artifact_of(&root)?;
    run_once(&without, &config_path)?;
    let standalone = plugin_dir(&root, "example.standalone")?;
    assert_eq!(read_at(&standalone.join("marker.txt"))?, "standalone\n");
    assert!(
        plugin_dir(&root, "north.agents")?
            .join("agents/shared.toml")
            .is_file(),
        "disabling Agents keeps its configuration"
    );

    // Re-enabling restores the original composition.
    write_config(&config_path, &repo, &rev, false, false, "agents")?;
    assert!(matches!(sync(&config_path)?, SyncOutcome::Built { .. }));
    let restored = artifact_of(&root)?;
    run_once(&restored, &config_path)?;

    // An installation alias change keeps the canonical identity.
    write_config(&config_path, &repo, &rev, false, false, "definitions")?;
    assert!(matches!(sync(&config_path)?, SyncOutcome::Reused { .. }));
    run_once(&restored, &config_path)?;
    assert!(
        plugin_dir(&root, "north.agents")?
            .join("config.toml")
            .is_file()
    );
    Ok(())
}

#[tokio::test]
async fn composed_loop_service_reaches_an_independent_consumer() -> R {
    let (_tmp, dir) = private_tempdir()?;
    let (repo, rev) = prepare_repository(&dir)?;
    let config_path = dir.join("north.toml");
    write_loop_config(&config_path, &repo, &rev)?;
    assert!(matches!(sync(&config_path)?, SyncOutcome::Built { .. }));
    let instance = root(&config_path)?;
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let artifact = artifact::path_for(&instance, lock.composition(), digest);
    let registry = icr::registry_of(&artifact::cargo_lock_path_for(
        &instance,
        lock.composition(),
        digest,
    ))?;
    write_loop_service_config(&config_path, &repo, &rev, &registry)?;
    run_once(&artifact, &config_path)?;
    let marker = read_at(&plugin_dir(&instance, "example.loop-consumer")?.join("marker.txt"))?;
    assert_eq!(marker, "loop=cancelled\n");
    let probe = plugin_dir(&instance, "example.loop-consumer")?.join("filesystem.txt");
    assert_eq!(read_at(&probe)?, "absent");
    filesystem::enable_and_run(&dir, &repo, &rev, &instance, &config_path).await
}
