//! Bounded reads and confined instruction paths.
//!
//! The local configuration tree belongs to the operator. These checks keep a
//! path inside the assigned tree and bound every read; they are not a sandbox
//! against a concurrent local attacker with access to the same tree.

use crate::error::AgentConfigError;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Maximum bytes of `config.toml`.
pub(crate) const CONFIG_BYTES: usize = 64 * 1024;
/// Maximum bytes of one agent definition.
pub(crate) const DEFINITION_BYTES: usize = 64 * 1024;
/// Maximum bytes of one prompt.
pub(crate) const PROMPT_BYTES: usize = 256 * 1024;
/// Maximum `agents/` entries examined.
pub(crate) const MAX_ENTRIES: usize = 256;
/// Aggregate bytes of configuration and prompts read at startup.
pub(crate) const READ_BUDGET: usize = 16 * 1024 * 1024;

/// Remaining aggregate read allowance.
pub(crate) struct Budget {
    remaining: usize,
}

impl Budget {
    pub(crate) fn new(total: usize) -> Self {
        Self { remaining: total }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), AgentConfigError> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(AgentConfigError::LimitExceeded)?;
        Ok(())
    }
}

/// Reads one regular file as UTF-8 within its own and the aggregate bound.
///
/// The check uses the bytes actually read, not only metadata. The caller has
/// already established the file's nature when a non-following check matters.
pub(crate) fn read_bounded(
    path: &Path,
    limit: usize,
    budget: &mut Budget,
) -> Result<String, AgentConfigError> {
    let io = |source| AgentConfigError::Io {
        path: path.to_path_buf(),
        source,
    };
    let file = File::open(path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(AgentConfigError::NonRegularFile {
            path: path.to_path_buf(),
        });
    }
    let allowance = u64::try_from(limit.saturating_add(1)).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(allowance)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() > limit {
        return Err(AgentConfigError::LimitExceeded);
    }
    budget.charge(bytes.len())?;
    String::from_utf8(bytes).map_err(|_| AgentConfigError::InvalidUtf8 {
        path: path.to_path_buf(),
    })
}

/// Resolves an instruction file path confined to the assigned `prompts/` tree.
///
/// # Errors
/// Rejects absolute paths, root or prefix components, `.` and `..`, any path
/// outside `prompts/`, symlinked components and non-regular files.
pub(crate) fn prompt_path(directory: &Path, relative: &Path) -> Result<PathBuf, AgentConfigError> {
    let mut components = relative.components();
    let first_is_prompts = matches!(
        components.next(),
        Some(Component::Normal(name)) if name == "prompts"
    );
    if relative.is_absolute() || !first_is_prompts {
        return Err(AgentConfigError::InvalidInstructionsPath);
    }
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(AgentConfigError::InvalidInstructionsPath);
    }
    let mut path = directory.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        path.push(name);
        let metadata = std::fs::symlink_metadata(&path).map_err(|source| AgentConfigError::Io {
            path: path.clone(),
            source,
        })?;
        let allowed = if components.peek().is_some() {
            metadata.is_dir()
        } else {
            metadata.is_file()
        };
        if metadata.file_type().is_symlink() || !allowed {
            return Err(AgentConfigError::NonRegularFile { path });
        }
    }
    Ok(path)
}
