//! Real composed host for Agent Loop: Git synchronization, generated build,
//! daemon readiness, independent service consumption, RAEP execution,
//! observation, restart reopen, and Filesystem tool contributions.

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
#[path = "composed/loop_client_dto.rs"]
mod loop_client_dto;
#[path = "composed/loop_e2e.rs"]
mod loop_e2e;
#[path = "composed/loop_setup.rs"]
mod loop_setup;
#[path = "composed/shell_witness.rs"]
mod shell_witness;
#[path = "composed/support.rs"]
mod support;
#[path = "composed/witness_suite.rs"]
mod witness_suite;
#[path = "composed/witness_suite_ext.rs"]
mod witness_suite_ext;

use config::{write_loop_config, write_loop_service_config};
use daemon::spawn;
use north_extension_api::ExtensionId;
use north_extension_host::commands::SyncOutcome;
use north_extension_host::{InstanceRoot, artifact, lockfile};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use support::{R, prepare_repository, private_tempdir, root, sync};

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
    assert_eq!(marker, "loop=unauthorized\n");
    let probe = plugin_dir(&instance, "example.loop-consumer")?.join("filesystem.txt");
    assert_eq!(read_at(&probe)?, "absent");
    filesystem::enable_and_run(&dir, &repo, &rev, &instance, &config_path).await
}
