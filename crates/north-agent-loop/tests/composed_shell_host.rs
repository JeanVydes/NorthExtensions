//! Real composed daemon witnesses for `north-shell` + `north-agent-loop` + RAEP.
#![cfg(feature = "native")]
#![allow(
    dead_code,
    unused_imports,
    reason = "shares composed/ test helper modules with composed_host"
)]

#[path = "composed/config.rs"]
mod config;
#[path = "composed/daemon.rs"]
mod daemon;
#[path = "composed/fixtures.rs"]
mod fixtures;
#[path = "composed/icr.rs"]
mod icr;
#[path = "composed/loop_client.rs"]
mod loop_client;
#[path = "composed/loop_client_dto.rs"]
mod loop_client_dto;
#[path = "composed/loop_setup.rs"]
mod loop_setup;
#[path = "composed/shell.rs"]
mod shell;
#[path = "composed/shell_client.rs"]
mod shell_client;
#[path = "composed/shell_jobs_wire.rs"]
mod shell_jobs_wire;
#[path = "composed/shell_pty.rs"]
mod shell_pty;
#[path = "composed/shell_pty_ops.rs"]
mod shell_pty_ops;
#[path = "composed/shell_wait.rs"]
mod shell_wait;
#[path = "composed/support.rs"]
mod support;

use north_extension_api::ExtensionId;
use north_extension_host::{InstanceRoot, artifact, lockfile};
use std::path::PathBuf;
use std::str::FromStr;
use support::{R, prepare_repository, private_tempdir, root};

#[allow(dead_code, reason = "shared composed module helper")]
fn artifact_of(root: &InstanceRoot) -> R<PathBuf> {
    let lock = lockfile::load(&root.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    Ok(artifact::path_for(root, lock.composition(), digest))
}

#[allow(dead_code, reason = "shared composed module helper")]
fn plugin_dir(root: &InstanceRoot, id: &str) -> R<PathBuf> {
    Ok(root.extension_dir(&ExtensionId::from_str(id)?))
}

#[tokio::test]
async fn composed_shell_lifecycle_queries_detach_and_notifications() -> R {
    let (_tmp, dir) = private_tempdir()?;
    let (repo, rev) = prepare_repository(&dir)?;
    let config_path = dir.join("north.toml");
    let instance = root(&config_path)?;
    Box::pin(shell::run_witnesses(
        &dir,
        &repo,
        &rev,
        &instance,
        &config_path,
    ))
    .await
}
