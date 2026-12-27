//! Safe filesystem primitives: private creation, no symlink following for
//! opened files, durable synchronization, and non-following removal.

use north_conversations::{BackendFailure, StorageOperation, StoreError};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Wraps an io failure as a backend failure without rendering its text.
pub fn backend(operation: StorageOperation, source: io::Error) -> StoreError {
    StoreError::Backend(BackendFailure {
        operation,
        source: Box::new(source),
    })
}

/// Creates a directory (and parents) with private permissions where supported.
pub fn ensure_dir(path: &Path) -> Result<(), StoreError> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(backend(
            StorageOperation::Open,
            io::Error::new(io::ErrorKind::AlreadyExists, "not a directory"),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_dir_private(path)?;
            // A concurrent creator may have won; accept an existing directory.
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_dir() => Ok(()),
                Ok(_) => Err(backend(
                    StorageOperation::Open,
                    io::Error::new(io::ErrorKind::AlreadyExists, "not a directory"),
                )),
                Err(error) => Err(backend(StorageOperation::Open, error)),
            }
        }
        Err(error) => Err(backend(StorageOperation::Open, error)),
    }
}

fn create_dir_private(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(path)
            .map_err(|error| backend(StorageOperation::Write, error))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path).map_err(|error| backend(StorageOperation::Write, error))
    }
}

/// Verifies that `path` exists as a plain file and is not a symlink.
pub fn ensure_plain_file(path: &Path) -> Result<(), StoreError> {
    let meta =
        std::fs::symlink_metadata(path).map_err(|error| backend(StorageOperation::Open, error))?;
    let kind = meta.file_type();
    if kind.is_symlink() || !kind.is_file() {
        return Err(backend(
            StorageOperation::Open,
            io::Error::new(io::ErrorKind::InvalidInput, "not a plain file"),
        ));
    }
    Ok(())
}

/// Verifies that `path` exists as a plain directory and is not a symlink.
pub fn ensure_plain_dir(path: &Path) -> Result<(), StoreError> {
    let meta =
        std::fs::symlink_metadata(path).map_err(|error| backend(StorageOperation::Open, error))?;
    let kind = meta.file_type();
    if kind.is_symlink() || !kind.is_dir() {
        return Err(backend(
            StorageOperation::Open,
            io::Error::new(io::ErrorKind::InvalidInput, "not a plain directory"),
        ));
    }
    Ok(())
}

/// Opens an existing plain file read-only; symlinks are rejected.
pub fn open_read(path: &Path) -> Result<File, StoreError> {
    ensure_plain_file(path)?;
    OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|error| backend(StorageOperation::Open, error))
}

/// Opens an existing plain file for appending; symlinks are rejected.
pub fn open_append(path: &Path) -> Result<File, StoreError> {
    ensure_plain_file(path)?;
    OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|error| backend(StorageOperation::Open, error))
}

/// Creates a new plain file exclusively with private permissions.
pub fn create_exclusive(path: &Path) -> Result<File, StoreError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| backend(StorageOperation::Write, error))
}

/// Opens or creates a lock file; lock files are never deleted by the backend.
pub fn open_lock_file(path: &Path) -> Result<File, StoreError> {
    if path.exists() {
        ensure_plain_file(path)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| backend(StorageOperation::Lock, error))
}

/// Synchronizes a file to durable storage.
pub fn sync_file(file: &File) -> Result<(), StoreError> {
    file.sync_all()
        .map_err(|error| backend(StorageOperation::Synchronize, error))
}

/// Synchronizes a directory so a rename or creation inside it is durable.
pub fn sync_dir(path: &Path) -> Result<(), StoreError> {
    let file = OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|error| backend(StorageOperation::Synchronize, error))?;
    sync_file(&file)
}

/// Writes all bytes and synchronizes the file.
pub fn write_and_sync(file: &mut File, bytes: &[u8]) -> Result<(), StoreError> {
    file.write_all(bytes)
        .map_err(|error| backend(StorageOperation::Write, error))?;
    sync_file(file)
}

/// Renames `from` to `to`, refusing to overwrite an existing destination.
pub fn rename_no_overwrite(from: &Path, to: &Path) -> Result<(), StoreError> {
    reject_existing(to)?;
    std::fs::rename(from, to).map_err(|error| backend(StorageOperation::Rename, error))
}

/// Fails when `path` already exists in any form, including as a symlink.
pub fn reject_existing(path: &Path) -> Result<(), StoreError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(backend(
            StorageOperation::Rename,
            io::Error::new(io::ErrorKind::AlreadyExists, "destination exists"),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(backend(StorageOperation::Open, error)),
    }
}

/// Removes a file or directory tree without following symlinks inside it.
/// Symlinks themselves are unlinked, never traversed.
pub fn remove_tree(path: &Path) -> Result<(), StoreError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(backend(StorageOperation::Remove, error)),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        std::fs::remove_file(path).map_err(|error| backend(StorageOperation::Remove, error))?;
        return Ok(());
    }
    let mut pending: Vec<PathBuf> = vec![path.to_path_buf()];
    let mut dirs: Vec<PathBuf> = Vec::new();
    while let Some(dir) = pending.pop() {
        dirs.push(dir.clone());
        let entries =
            std::fs::read_dir(&dir).map_err(|error| backend(StorageOperation::Enumerate, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| backend(StorageOperation::Enumerate, error))?;
            let entry_path = entry.path();
            let entry_meta = std::fs::symlink_metadata(&entry_path)
                .map_err(|error| backend(StorageOperation::Remove, error))?;
            if entry_meta.file_type().is_symlink() || !entry_meta.is_dir() {
                std::fs::remove_file(&entry_path)
                    .map_err(|error| backend(StorageOperation::Remove, error))?;
            } else {
                pending.push(entry_path);
            }
        }
    }
    for dir in dirs.iter().rev() {
        std::fs::remove_dir(dir).map_err(|error| backend(StorageOperation::Remove, error))?;
    }
    Ok(())
}

/// Lists immediate entry names of a directory, without following entries.
pub fn entry_names(path: &Path) -> Result<Vec<String>, StoreError> {
    let entries =
        std::fs::read_dir(path).map_err(|error| backend(StorageOperation::Enumerate, error))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| backend(StorageOperation::Enumerate, error))?;
        names.push(entry.file_name().into_string().map_err(|_| {
            backend(
                StorageOperation::Enumerate,
                io::Error::new(io::ErrorKind::InvalidData, "non-utf8 entry"),
            )
        })?);
    }
    Ok(names)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineEnd {
    Lf,
    Eof,
    OversizeLf,
    OversizeEof,
}

pub(crate) struct BoundedLines {
    pub(crate) reader: BufReader<std::fs::File>,
    pub(crate) max_record_bytes: usize,
}

impl BoundedLines {
    pub(crate) fn next_line(&mut self) -> Result<Option<(Vec<u8>, LineEnd)>, StoreError> {
        let mut buf: Vec<u8> = Vec::new();
        let mut oversize = false;
        loop {
            let chunk = self
                .reader
                .fill_buf()
                .map_err(|error| backend(north_conversations::StorageOperation::Read, error))?;
            if chunk.is_empty() {
                if buf.is_empty() && !oversize {
                    return Ok(None);
                }
                return Ok(Some((
                    buf,
                    if oversize {
                        LineEnd::OversizeEof
                    } else {
                        LineEnd::Eof
                    },
                )));
            }
            if let Some(pos) = chunk.iter().position(|byte| *byte == b'\n') {
                let take = pos.saturating_add(1);
                if !oversize && buf.len().saturating_add(take) <= self.max_record_bytes {
                    buf.extend_from_slice(chunk.get(..take).unwrap_or(&[]));
                } else {
                    oversize = true;
                }
                self.reader.consume(take);
                return Ok(Some((
                    buf,
                    if oversize {
                        LineEnd::OversizeLf
                    } else {
                        LineEnd::Lf
                    },
                )));
            }
            if !oversize && buf.len().saturating_add(chunk.len()) <= self.max_record_bytes {
                buf.extend_from_slice(chunk);
            } else {
                oversize = true;
            }
            let consumed = chunk.len();
            self.reader.consume(consumed);
        }
    }
}
