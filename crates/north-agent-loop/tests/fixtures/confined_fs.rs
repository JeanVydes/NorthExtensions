//! Linux-only read adapter for the SDK. The operator supplies a trusted local
//! directory, not a model-selected path, and must exclude secrets. This is not
//! isolation against a privileged actor changing mounts or local file contents.

use std::io::Read as _;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::task::TaskTracker;

use norte_core::{Error, Result};
use norte_tools::files::{FileKind, FileSystem};
use rustix::fs::{self, FileType, Mode, OFlags, ResolveFlags};

// Bound physical workers across all calls using this root.
const MAX_READ_WORKERS: usize = 4;
const MAX_BYTES: usize = 256 * 1024;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone)]
pub(crate) struct Root(Arc<Directory>);

struct Directory {
    root: OwnedFd,
    proc_fds: OwnedFd,
    workers: Arc<tokio::sync::Semaphore>,
    closed: Mutex<bool>,
    tasks: TaskTracker,
}

impl Root {
    /// Opens a trusted directory, failing closed without openat2 and procfs.
    pub(crate) fn open(operator_path: &Path) -> Result<Self> {
        if !operator_path.is_absolute()
            || operator_path
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(Error::InvalidInput(
                "read root must be an absolute directory without parent traversal".to_owned(),
            ));
        }
        let root = fs::openat2(
            fs::CWD,
            operator_path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(io)?;
        let global_root = fs::stat("/").map_err(io)?;
        let scoped_root = fs::fstat(&root).map_err(io)?;
        if (scoped_root.st_dev, scoped_root.st_ino) == (global_root.st_dev, global_root.st_ino) {
            return Err(Error::InvalidInput(
                "read requires a dedicated directory".to_owned(),
            ));
        }
        let proc_fds = fs::open(
            "/proc/self/fd",
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io)?;
        if fs::fstatfs(&proc_fds).map_err(io)?.f_type != fs::PROC_SUPER_MAGIC
            || fs::fstatfs(&root).map_err(io)?.f_type == fs::PROC_SUPER_MAGIC
        {
            return Err(Error::InvalidInput(
                "unsupported read filesystem".to_owned(),
            ));
        }
        Ok(Self(Arc::new(Directory {
            root,
            proc_fds,
            workers: Arc::new(tokio::sync::Semaphore::new(MAX_READ_WORKERS)),
            closed: Mutex::new(false),
            tasks: TaskTracker::new(),
        })))
    }

    /// Closes admission and waits for all physical reads.
    pub(crate) async fn shutdown(&self) {
        {
            let mut closed = self
                .0
                .closed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *closed = true;
            let _ = self.0.tasks.close();
        }
        self.0.tasks.wait().await;
    }

    /// Bind to the current execution's cancellation and read grant.
    pub(crate) fn bind(
        &self,
        allowed: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<dyn FileSystem> {
        Arc::new(ScopedRead {
            root: Arc::clone(&self.0),
            allowed: Arc::new(allowed),
        })
    }
}

struct ScopedRead {
    root: Arc<Directory>,
    allowed: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Directory {
    fn pin(&self, path: &Path) -> Result<OwnedFd> {
        if path.as_os_str().len() > MAX_PATH_BYTES
            || path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(Error::InvalidInput(
                "read requires a bounded relative path".to_owned(),
            ));
        }
        fs::openat2(
            &self.root,
            path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH
                | ResolveFlags::NO_SYMLINKS
                | ResolveFlags::NO_MAGICLINKS
                | ResolveFlags::NO_XDEV,
        )
        .map_err(io)
    }

    fn read(&self, path: &Path, max_bytes: usize, allowed: &dyn Fn() -> bool) -> Result<Vec<u8>> {
        check(allowed)?;
        // A path-only fd cannot block on a FIFO or trigger a device open.
        let pin = self.pin(path)?;
        let stat = fs::fstat(&pin).map_err(io)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
            return Err(Error::InvalidInput(
                "read requires an unaliased regular file".to_owned(),
            ));
        }
        check(allowed)?;
        // Reopen the pinned inode, never the model-supplied name. Keep pin live
        // so its numeric descriptor cannot be recycled before the reopen.
        let fd = fs::openat(
            &self.proc_fds,
            pin.as_raw_fd().to_string(),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io)?;
        let actual = fs::fstat(&fd).map_err(io)?;
        if (stat.st_dev, stat.st_ino) != (actual.st_dev, actual.st_ino) {
            return Err(Error::InvalidInput(
                "read descriptor identity changed".to_owned(),
            ));
        }
        let max_bytes = max_bytes.min(MAX_BYTES);
        let mut file = std::fs::File::from(fd)
            .take(u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX));
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            check(allowed)?;
            let count = file.read(&mut chunk).map_err(Error::Io)?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(
                chunk
                    .get(..count)
                    .ok_or_else(|| Error::Io(std::io::Error::other("read exceeded its buffer")))?,
            );
            if bytes.len() > max_bytes {
                return Err(Error::LimitExceeded {
                    what: "read bytes".to_owned(),
                    limit: max_bytes,
                });
            }
        }
        check(allowed)?;
        Ok(bytes)
    }
}

#[async_trait::async_trait]
impl FileSystem for ScopedRead {
    async fn kind(&self, _: &Path) -> Result<FileKind> {
        Err(denied())
    }

    async fn read(&self, path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
        check(&*self.allowed)?;
        if path.as_os_str().len() > MAX_PATH_BYTES {
            return Err(Error::InvalidInput("read path too long".to_owned()));
        }
        let worker = {
            let closed = self.root.closed.lock().map_err(|_| denied())?;
            if *closed {
                return Err(denied());
            }
            check(&*self.allowed)?;
            let permit = Arc::clone(&self.root.workers)
                .try_acquire_owned()
                .map_err(|_| Error::LimitExceeded {
                    what: "concurrent read workers".to_owned(),
                    limit: MAX_READ_WORKERS,
                })?;
            let path = path.to_owned();
            let allowed = Arc::clone(&self.allowed);
            let root = Arc::clone(&self.root);
            self.root.tasks.spawn_blocking(move || {
                // Capacity belongs to the worker even if the waiter is dropped.
                let _permit = permit;
                root.read(&path, max_bytes, &*allowed)
            })
        };
        let bytes = worker
            .await
            .map_err(|error| Error::Io(std::io::Error::other(error)))??;
        check(&*self.allowed)?;
        Ok(bytes)
    }

    async fn write(&self, _: &Path, _: &[u8]) -> Result<()> {
        Err(denied())
    }

    async fn create(&self, _: &Path, _: &[u8]) -> Result<bool> {
        Err(denied())
    }

    async fn missing_parents(&self, _: &Path) -> Result<Vec<PathBuf>> {
        Err(denied())
    }
}

fn denied() -> Error {
    Error::Io(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
}

fn check(allowed: &dyn Fn() -> bool) -> Result<()> {
    if allowed() { Ok(()) } else { Err(denied()) }
}

fn io(error: rustix::io::Errno) -> Error {
    Error::Io(error.into())
}
