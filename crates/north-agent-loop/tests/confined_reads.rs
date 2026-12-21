//! Test-only confinement fixture exercising the SDK's native Read tool.
#![cfg(target_os = "linux")]

#[path = "fixtures/confined_fs.rs"]
mod confined_fs;

use confined_fs::Root;
use norte_core::{FnExecutor, Part, ToolContext};
use norte_tools::{ReadRequest, ReadTool};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio_util::sync::CancellationToken;

type R = Result<(), Box<dyn std::error::Error>>;

async fn read(root: &Root, path: &str, allowed: Arc<AtomicBool>, context: &ToolContext) -> bool {
    let cancelled = context.cancellation();
    let files = root.bind(move || allowed.load(Ordering::SeqCst) && !cancelled.is_cancelled());
    let tool = ReadTool::new().with_file_system(files);
    let result = tool
        .call_with_context(context, ReadRequest::new(path))
        .await;
    result.is_ok_and(|output| {
        !output.is_error
            && output
                .parts
                .iter()
                .any(|part| matches!(part, Part::Text(text) if text.text.contains("inside-marker")))
    })
}

#[tokio::test]
async fn confined_reads_pin_the_root_reject_aliases_and_revoke() -> R {
    let temporary = tempfile::tempdir()?;
    let base = temporary.path().canonicalize()?;
    let directory = base.join("allowed");
    std::fs::create_dir(&directory)?;
    std::fs::write(directory.join("file"), "inside-marker")?;
    std::fs::write(base.join("outside"), "inside-marker")?;
    std::os::unix::fs::symlink(base.join("outside"), directory.join("link"))?;
    std::fs::hard_link(base.join("outside"), directory.join("hard"))?;
    assert!(
        std::process::Command::new("mkfifo")
            .arg(directory.join("fifo"))
            .status()?
            .success()
    );
    std::fs::write(directory.join("large"), vec![b'x'; 300 * 1024])?;
    let root = Root::open(&directory)?;
    let allowed = Arc::new(AtomicBool::new(true));
    let context = ToolContext::new();
    assert!(read(&root, "file", Arc::clone(&allowed), &context).await);
    for path in [
        "../outside",
        "link",
        "hard",
        "fifo",
        "large",
        "/etc/passwd",
        "/proc/self/fd/0",
    ] {
        assert!(
            !read(&root, path, Arc::clone(&allowed), &context).await,
            "{path}"
        );
    }
    std::fs::rename(&directory, base.join("original"))?;
    std::fs::create_dir(&directory)?;
    std::fs::write(directory.join("file"), "replacement")?;
    assert!(read(&root, "file", Arc::clone(&allowed), &context).await);
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let cancelled = ToolContext::new().with_cancellation(cancellation);
    assert!(!read(&root, "file", Arc::clone(&allowed), &cancelled).await);
    allowed.store(false, Ordering::SeqCst);
    assert!(!read(&root, "file", Arc::clone(&allowed), &context).await);
    root.shutdown().await;
    allowed.store(true, Ordering::SeqCst);
    assert!(!read(&root, "file", allowed, &context).await);
    assert!(Root::open(Path::new("/")).is_err());
    Ok(())
}

#[tokio::test]
async fn reads_do_not_cross_a_mounted_filesystem() -> R {
    use std::os::unix::fs::MetadataExt;

    let device = std::fs::metadata("/dev")?.dev();
    let shared = std::fs::metadata("/dev/shm")?.dev();
    assert_ne!(
        device, shared,
        "the fixture requires a separate /dev/shm mount"
    );
    let temporary = tempfile::tempdir_in("/dev/shm")?;
    std::fs::write(temporary.path().join("file"), "inside-marker")?;
    let local = Root::open(temporary.path())?;
    let allowed = Arc::new(AtomicBool::new(true));
    let context = ToolContext::new();
    assert!(read(&local, "file", Arc::clone(&allowed), &context).await);
    let name = temporary
        .path()
        .file_name()
        .ok_or("temporary name")?
        .to_str()
        .ok_or("utf8 name")?;
    let parent = Root::open(Path::new("/dev"))?;
    assert!(!read(&parent, &format!("shm/{name}/file"), allowed, &context).await);
    parent.shutdown().await;
    local.shutdown().await;
    Ok(())
}
