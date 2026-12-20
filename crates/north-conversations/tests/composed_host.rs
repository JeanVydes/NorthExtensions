//! Real composed host: Git synchronization, generated build, daemon
//! readiness, restart persistence, disable/re-enable and alias identity.
#![cfg(feature = "jsonl")]

#[path = "composed/daemon.rs"]
mod daemon;
#[path = "composed/fixtures.rs"]
mod fixtures;
#[path = "composed/support.rs"]
mod support;

use daemon::spawn;
use north_conversations::storage::jsonl::JsonlStore;
use north_extension_api::ExtensionId;
use north_extension_host::commands::SyncOutcome;
use north_extension_host::error::{GraphError, HostError};
use north_extension_host::{artifact, lockfile};
use std::str::FromStr;
use support::{
    R, prepare_repository, private_tempdir, read, root, snapshot_tree, sync, write_config,
};

fn conversations_dir(root: &north_extension_host::InstanceRoot) -> R<std::path::PathBuf> {
    Ok(root.extension_dir(&ExtensionId::from_str("north.conversations")?))
}

fn consumer_dir(root: &north_extension_host::InstanceRoot) -> R<std::path::PathBuf> {
    Ok(root.extension_dir(&ExtensionId::from_str("example.conversations-consumer")?))
}

fn run_once(artifact: &std::path::Path, config: &std::path::Path) -> R {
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
    reason = "one sequential acceptance scenario shares a single composed build"
)]
fn composed_conversations_service_lifecycle() -> R {
    let (_tmp, dir) = private_tempdir()?;
    let (repo, conversations_rev, consumer_rev) = prepare_repository(&dir)?;
    let config = dir.join("north.toml");
    write_config(
        &config,
        &repo,
        &conversations_rev,
        &consumer_rev,
        false,
        "conversations",
        false,
    )?;
    let root = root(&config)?;

    // CV-B23: real Git resolution, generated composition and compilation.
    let outcome = sync(&config)?;
    let SyncOutcome::Built {
        composition: original_composition,
        ..
    } = outcome
    else {
        return Err("first sync must build".into());
    };
    let lock = lockfile::load(&root.lockfile())?;
    let locked_artifact = lock.artifact().ok_or("artifact")?;
    let artifact = artifact::path_for(&root, lock.composition(), locked_artifact.digest());

    // CV-B26: committed history survives a graceful shutdown and restart.
    run_once(&artifact, &config)?;
    let consumer = consumer_dir(&root)?;
    let conversations = conversations_dir(&root)?;
    assert_eq!(read(&consumer.join("result.txt"))?, "created\n");
    let observer = root.extension_dir(&ExtensionId::from_str("example.conversations-observer")?);
    assert_eq!(
        read(&observer.join("result.txt"))?,
        "same-instance;appended\n",
        "independent consumers must share the instance and append"
    );
    let identity = read(&consumer.join("conversation.id"))?;
    assert!(
        conversations.join("data").read_dir()?.next().is_some(),
        "backend data was not written under the canonical plugin root"
    );
    run_once(&artifact, &config)?;
    assert_eq!(
        read(&consumer.join("result.txt"))?,
        "restart-ok:persisted|observer second\n",
        "both consumers' committed messages survive restart"
    );
    assert_eq!(
        read(&observer.join("result.txt"))?,
        "same-instance;present\n"
    );
    assert_eq!(read(&consumer.join("conversation.id"))?, identity);

    // CV-B24/CV-B27: a required service from a disabled provider fails
    // before readiness, and the persistent directory is preserved.
    write_config(
        &config,
        &repo,
        &conversations_rev,
        &consumer_rev,
        true,
        "conversations",
        false,
    )?;
    let error = sync(&config);
    let is_missing = error.as_ref().err().is_some_and(|error| {
        error.downcast_ref::<HostError>().is_some_and(|host| {
            matches!(host, HostError::Graph(GraphError::MissingDependency { .. }))
        })
    });
    assert!(is_missing, "{error:?}");
    assert!(conversations.join("data").exists());
    // A directly invoked obsolete host rejects the changed declarations.
    let direct = std::process::Command::new(&artifact)
        .arg("--config")
        .arg(&config)
        .env("NORTH_DAEMON_TOKEN", support::TOKEN)
        .output()?;
    assert!(
        !direct.status.success(),
        "obsolete composed host must reject"
    );

    // CV-B28: re-enabling restores access to the previous history.
    write_config(
        &config,
        &repo,
        &conversations_rev,
        &consumer_rev,
        false,
        "conversations",
        false,
    )?;
    assert!(matches!(sync(&config)?, SyncOutcome::Reused { .. }));
    run_once(&artifact, &config)?;
    assert_eq!(
        read(&consumer.join("result.txt"))?,
        "restart-ok:persisted|observer second\n"
    );

    // CV-B29: an alias change keeps the canonical identity and directory.
    write_config(
        &config,
        &repo,
        &conversations_rev,
        &consumer_rev,
        false,
        "history",
        false,
    )?;
    assert!(matches!(sync(&config)?, SyncOutcome::Reused { .. }));
    run_once(&artifact, &config)?;
    assert_eq!(
        read(&consumer.join("result.txt"))?,
        "restart-ok:persisted|observer second\n"
    );
    assert!(conversations.join("data").exists());

    // CB-04: a successful disable of Conversations and its dependent
    // fixtures keeps the canonical history untouched.
    let history_before = snapshot_tree(&conversations)?;
    write_config(
        &config,
        &repo,
        &conversations_rev,
        &consumer_rev,
        true,
        "conversations",
        true,
    )?;
    assert!(matches!(sync(&config)?, SyncOutcome::Built { .. }));
    let disabled_lock = lockfile::load(&root.lockfile())?;
    let disabled_artifact = artifact::path_for(
        &root,
        disabled_lock.composition(),
        disabled_lock.artifact().ok_or("artifact")?.digest(),
    );
    run_once(&disabled_artifact, &config)?;
    assert_eq!(snapshot_tree(&conversations)?, history_before);
    assert_eq!(
        read(&consumer.join("conversation.id"))?,
        identity,
        "disabled composition must not touch consumer state"
    );

    // Re-enabling all restores the original composition and history.
    write_config(
        &config,
        &repo,
        &conversations_rev,
        &consumer_rev,
        false,
        "conversations",
        false,
    )?;
    let restored = sync(&config)?;
    let restored_composition = match &restored {
        SyncOutcome::Built { composition, .. } | SyncOutcome::Reused { composition } => {
            composition.clone()
        }
        SyncOutcome::NoExtensions => return Err("re-enable must compose extensions".into()),
    };
    assert_eq!(
        restored_composition, original_composition,
        "re-enable must restore the original composition"
    );
    run_once(&artifact, &config)?;
    assert_eq!(
        read(&consumer.join("result.txt"))?,
        "restart-ok:persisted|observer second\n"
    );
    assert_eq!(read(&consumer.join("conversation.id"))?, identity);

    // Contract-only consumers still see the same public backend path.
    let _: fn(
        &std::path::Path,
        north_conversations::StorageConfig,
    ) -> Result<JsonlStore, north_conversations::StoreError> = JsonlStore::open;
    Ok(())
}
