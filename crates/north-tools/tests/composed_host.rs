//! Real composed host: Git synchronization, generated build, daemon readiness
//! and tool contributions from independent provider extensions.

#[path = "composed/daemon.rs"]
mod daemon;
#[path = "composed/fixtures.rs"]
mod fixtures;
#[path = "composed/support.rs"]
mod support;

use daemon::spawn;
use north_extension_api::ExtensionId;
use north_extension_host::commands::SyncOutcome;
use north_extension_host::{artifact, lockfile};
use std::str::FromStr;
use support::{R, prepare_repository, private_tempdir, read, root, sync, write_config};

#[tokio::test]
async fn composed_tool_contributions() -> R {
    let (_tmp, dir) = private_tempdir()?;
    let (repo, rev) = prepare_repository(&dir)?;
    let config = dir.join("north.toml");
    write_config(&config, &repo, &rev)?;
    let root = root(&config)?;
    let synced = sync(&config);
    if synced.is_err() {
        eprintln!("DEBUG preserved instance at {}", dir.display());
        std::mem::forget(_tmp);
        return Err(format!("sync failed: {synced:?}").into());
    }
    assert!(matches!(synced?, SyncOutcome::Built { .. }));
    let lock = lockfile::load(&root.lockfile())?;
    let published = lock.artifact().ok_or("artifact")?;
    let artifact = artifact::path_for(&root, lock.composition(), published.digest());

    let mut daemon = spawn(&artifact, &config)?;
    daemon.wait_ready()?;
    let consumer = root.extension_dir(&ExtensionId::from_str("example.tool-consumer")?);
    let deadline = std::time::Instant::now()
        .checked_add(std::time::Duration::from_secs(180))
        .ok_or("deadline")?;
    while !consumer.join("result.txt").is_file() {
        if std::time::Instant::now() >= deadline {
            return Err("consumer result timed out".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(daemon.terminate()?.success());

    let result = read(&consumer.join("result.txt"))?;
    assert!(
        result.contains("origins=example.tool-provider-a,example.tool-provider-b"),
        "{result}"
    );
    assert!(result.contains("tools=4"), "{result}");
    assert!(result.contains("file=search from a"), "{result}");
    assert!(result.contains("web=search from b"), "{result}");
    assert!(result.contains("filesystem=1"), "{result}");
    Ok(())
}
