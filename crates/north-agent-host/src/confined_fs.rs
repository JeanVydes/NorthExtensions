//! Linux-only read adapter for the SDK. The operator supplies a trusted local
//! directory, not a model-selected path, and must exclude secrets. This is not
//! isolation against a privileged actor changing mounts or local file contents.

use std::io::Read as _;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use norte_core::{Error, Result};
use norte_tools::files::{FileKind, FileSystem};
use rustix::fs::{self, FileType, Mode, OFlags, ResolveFlags};

const MAX_BYTES: usize = 256 * 1024;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone)]
pub(super) struct ConfinedRoot(Arc<Directory>);

struct Directory {
    root: OwnedFd,
    proc_fds: OwnedFd,
}

impl ConfinedRoot {
    /// Opens a trusted directory, failing closed without openat2 and procfs.
    pub(super) fn open(operator_path: &Path) -> Result<Self> {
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
        Ok(Self(Arc::new(Directory { root, proc_fds })))
    }

    /// Bind to the current execution's cancellation and read grant.
    pub(super) fn bind(
        &self,
        allowed: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<dyn FileSystem> {
        Arc::new(GrantedRead {
            root: Arc::clone(&self.0),
            allowed: Arc::new(allowed),
        })
    }
}

struct GrantedRead {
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
impl FileSystem for GrantedRead {
    async fn kind(&self, _: &Path) -> Result<FileKind> {
        Err(denied())
    }

    async fn read(&self, path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
        check(&*self.allowed)?;
        if path.as_os_str().len() > MAX_PATH_BYTES {
            return Err(Error::InvalidInput("read path too long".to_owned()));
        }
        let path = path.to_owned();
        let allowed = Arc::clone(&self.allowed);
        let root = Arc::clone(&self.root);
        let bytes = tokio::task::spawn_blocking(move || root.read(&path, max_bytes, &*allowed))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn bounded_and_revocable() -> Result<()> {
        assert!(ConfinedRoot::open(Path::new("/")).is_err());
        assert!(ConfinedRoot::open(Path::new("/tmp/..")).is_err());
        let directory = tempfile::tempdir().map_err(Error::Io)?;
        std::fs::write(directory.path().join("inside"), b"hello").map_err(Error::Io)?;
        let grant = Arc::new(AtomicBool::new(true));
        let bound = Arc::clone(&grant);
        let files =
            ConfinedRoot::open(directory.path())?.bind(move || bound.load(Ordering::Acquire));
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
        let files = ConfinedRoot::open(directory.path())?.bind(|| true);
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
}

#[cfg(test)]
mod race {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn replacing_name_after_pin_cannot_redirect_read() -> Result<()> {
        let directory = tempfile::tempdir().map_err(Error::Io)?;
        let outside = tempfile::tempdir().map_err(Error::Io)?;
        let target = directory.path().join("inside");
        let replacement = outside.path().join("private");
        std::fs::write(&target, b"inside").map_err(Error::Io)?;
        std::fs::write(&replacement, b"outside").map_err(Error::Io)?;
        let checks = AtomicUsize::new(0);
        let root = ConfinedRoot::open(directory.path())?;
        let read = root.0.read(Path::new("inside"), 16, &|| {
            if checks.fetch_add(1, Ordering::Relaxed) == 1 {
                std::fs::rename(&target, directory.path().join("renamed"))
                    .expect("rename pinned file");
                std::os::unix::fs::symlink(&replacement, &target).expect("replace name");
            }
            true
        })?;
        assert_eq!(read, b"inside");
        Ok(())
    }
}
