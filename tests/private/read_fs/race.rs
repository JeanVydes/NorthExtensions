use super::*;
use std::os::unix::fs::symlink;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[tokio::test]
async fn bounded_and_revocable() -> Result<()> {
    assert!(Root::open(Path::new("/")).is_err());
    assert!(Root::open(Path::new("/tmp/..")).is_err());
    let directory = tempfile::tempdir().map_err(Error::Io)?;
    std::fs::write(directory.path().join("inside"), b"hello").map_err(Error::Io)?;
    let grant = Arc::new(AtomicBool::new(true));
    let bound = Arc::clone(&grant);
    let files = Root::open(directory.path())?.bind(move || bound.load(Ordering::Acquire));
    assert_eq!(files.read(Path::new("inside"), 5).await?, b"hello");
    assert!(matches!(
        files.read(Path::new("inside"), 4).await,
        Err(Error::LimitExceeded { .. })
    ));
    assert!(files.write(Path::new("inside"), b"no").await.is_err());
    assert!(files.create(Path::new("new"), b"no").await.is_err());
    grant.store(false, Ordering::Release);
    assert!(files.read(Path::new("inside"), 5).await.is_err());
    Ok(())
}

#[tokio::test]
async fn rejects_escape_and_special_files() -> Result<()> {
    let directory = tempfile::tempdir().map_err(Error::Io)?;
    let outside = tempfile::tempdir().map_err(Error::Io)?;
    std::fs::write(outside.path().join("private"), b"outside").map_err(Error::Io)?;
    symlink(outside.path(), directory.path().join("link-dir")).map_err(Error::Io)?;
    symlink(
        outside.path().join("private"),
        directory.path().join("link-file"),
    )
    .map_err(Error::Io)?;
    fs::mknodat(
        fs::CWD,
        directory.path().join("fifo"),
        FileType::Fifo,
        Mode::RUSR,
        0,
    )
    .map_err(io)?;
    std::fs::hard_link(
        outside.path().join("private"),
        directory.path().join("hard"),
    )
    .map_err(Error::Io)?;
    let files = Root::open(directory.path())?.bind(|| true);
    for path in [
        "../private",
        "link-dir/private",
        "link-file",
        "fifo",
        "hard",
        ".",
        "/etc/passwd",
    ] {
        assert!(files.read(Path::new(path), 50).await.is_err(), "{path}");
    }
    Ok(())
}

#[test]
fn replacing_name_after_pin_cannot_redirect_read() -> Result<()> {
    let directory = tempfile::tempdir().map_err(Error::Io)?;
    let outside = tempfile::tempdir().map_err(Error::Io)?;
    let target = directory.path().join("inside");
    let replacement = outside.path().join("private");
    std::fs::write(&target, b"inside").map_err(Error::Io)?;
    std::fs::write(&replacement, b"outside").map_err(Error::Io)?;
    let checks = AtomicUsize::new(0);
    let root = Root::open(directory.path())?;
    let read = root.0.read(Path::new("inside"), 16, &|| {
        if checks.fetch_add(1, Ordering::Relaxed) == 1 {
            std::fs::rename(&target, directory.path().join("renamed")).expect("rename pinned file");
            std::os::unix::fs::symlink(&replacement, &target).expect("replace name");
        }
        true
    })?;
    assert_eq!(read, b"inside");
    Ok(())
}

#[tokio::test]
async fn dropped_waiter_leaves_capacity_with_the_worker() -> Result<()> {
    use std::sync::Mutex;
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    let directory = tempfile::tempdir().map_err(Error::Io)?;
    let path = Path::new("inside");
    std::fs::write(directory.path().join(path), b"ok").map_err(Error::Io)?;
    let root = Root::open(directory.path())?;
    let (entered, started) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let gate = Mutex::new(Some((entered, resume)));
    let caller = std::thread::current().id();
    let first = root.bind(move || {
        if std::thread::current().id() == caller {
            return true;
        }
        // Hold the real blocking worker at its first grant check.
        let signal = gate.lock().expect("worker gate").take();
        if let Some((entered, resume)) = signal {
            return entered.send(()).is_ok() && resume.blocking_recv().is_ok();
        }
        true
    });
    let mut waiter = first.read(path, 2);
    let mut context = Context::from_waker(Waker::noop());
    assert!(waiter.as_mut().poll(&mut context).is_pending());
    let guard = Duration::from_secs(10);
    timeout(guard, started)
        .await
        .expect("worker start")
        .expect("worker entered");
    drop(waiter);

    let denied = root.bind(|| false);
    assert!(
        matches!(denied.read(path, 2).await, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied)
    );
    let checks = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&checks);
    let next = root.clone().bind(move || {
        calls.fetch_add(1, Ordering::Relaxed);
        true
    });
    assert!(matches!(
        next.read(path, 2).as_mut().poll(&mut context),
        Poll::Ready(Err(Error::LimitExceeded { what, limit: 1 })) if what == "concurrent read workers"
    ));
    drop(next);
    // A queued worker would still hold the callback; a started one would
    // have checked it a second time. Neither can hide behind scheduling.
    let checks = Arc::try_unwrap(checks).expect("no queued worker");
    assert_eq!(checks.into_inner(), 1, "no worker-side check");
    release.send(()).expect("worker still waiting");
    drop(
        timeout(guard, root.0.workers.acquire())
            .await
            .expect("worker exit")
            .expect("open slot"),
    );
    assert_eq!(root.bind(|| true).read(path, 2).await?, b"ok");
    Ok(())
}

#[tokio::test]
async fn revocation_at_handback_suppresses_completed_bytes() -> Result<()> {
    let directory = tempfile::tempdir().map_err(Error::Io)?;
    let path = Path::new("inside");
    std::fs::write(directory.path().join(path), b"ok").map_err(Error::Io)?;
    let root = Root::open(directory.path())?;
    let caller = std::thread::current().id();
    let worker_ran = AtomicBool::new(false);
    let files = root.bind(move || {
        // Grant the entire read and revoke on the caller's first post-worker check.
        if std::thread::current().id() == caller {
            return !worker_ran.load(Ordering::Acquire);
        }
        worker_ran.store(true, Ordering::Release);
        true
    });
    assert!(
        matches!(files.read(path, 2).await, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied)
    );
    Ok(())
}
