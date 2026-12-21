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
/// Maximum `agents/` entries examined.
pub(crate) const MAX_ENTRIES: usize = 256;
/// Aggregate bytes of configuration and prompts read at startup.
pub(crate) const READ_BUDGET: usize = 16 * 1024 * 1024;

/// Escapes control characters so a value cannot inject lines into a
/// diagnostic.
pub(crate) fn sanitize(text: &str) -> String {
    let mut rendered = String::new();
    for character in text.chars() {
        if character.is_control() {
            rendered.extend(character.escape_debug());
        } else {
            rendered.push(character);
        }
    }
    rendered
}

/// Renders a path relative to the assigned root, escaping control characters.
pub(crate) fn display_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut rendered = String::new();
    for component in relative.components() {
        if !rendered.is_empty() {
            rendered.push('/');
        }
        rendered.push_str(&sanitize(&component.as_os_str().to_string_lossy()));
    }
    if rendered.is_empty() {
        rendered.push('.');
    }
    rendered
}

/// Remaining aggregate read allowance.
pub(crate) struct Budget {
    remaining: usize,
}

impl Budget {
    pub(crate) fn new(total: usize) -> Self {
        Self { remaining: total }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.remaining
    }

    fn charge(&mut self, bytes: usize, path: &str) -> Result<(), AgentConfigError> {
        self.remaining =
            self.remaining
                .checked_sub(bytes)
                .ok_or_else(|| AgentConfigError::LimitExceeded {
                    path: path.to_owned(),
                })?;
        Ok(())
    }
}

/// Reads one regular file as UTF-8 within its own and the aggregate bound.
///
/// At most one byte beyond the effective allowance is ever read, and that
/// byte exists only to detect an excess. The check uses the bytes actually
/// read, not only metadata. The caller has already established the file's
/// nature when a non-following check matters.
pub(crate) fn read_bounded(
    root: &Path,
    path: &Path,
    limit: usize,
    budget: &mut Budget,
) -> Result<String, AgentConfigError> {
    let io = |source| AgentConfigError::Io {
        path: display_path(root, path),
        source,
    };
    let file = File::open(path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(AgentConfigError::NonRegularFile {
            path: display_path(root, path),
        });
    }
    let available = budget.remaining();
    let allowance = limit.min(available).saturating_add(1);
    let mut bytes = Vec::new();
    file.take(u64::try_from(allowance).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() > limit || bytes.len() > available {
        return Err(AgentConfigError::LimitExceeded {
            path: display_path(root, path),
        });
    }
    budget.charge(bytes.len(), &display_path(root, path))?;
    String::from_utf8(bytes).map_err(|_| AgentConfigError::InvalidUtf8 {
        path: display_path(root, path),
    })
}

/// Resolves an instruction file path confined to the assigned `prompts/`
/// directory.
///
/// # Errors
/// Rejects absolute paths, root or prefix components, `.` and `..`, an empty
/// component, `prompts` without a file component, a `prompts` entry that is
/// not an existing directory, symlinked components and non-regular files.
pub(crate) fn prompt_path(directory: &Path, relative: &Path) -> Result<PathBuf, AgentConfigError> {
    let text = relative
        .to_str()
        .ok_or_else(|| AgentConfigError::InvalidInstructionsPath {
            path: display_path(directory, relative),
        })?;
    let parts: Vec<&str> = text.split('/').collect();
    let shaped = relative.is_absolute()
        || parts.len() < 2
        || parts.first() != Some(&"prompts")
        || parts
            .iter()
            .any(|part| part.is_empty() || *part == "." || *part == "..");
    if shaped
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(AgentConfigError::InvalidInstructionsPath {
            path: display_path(directory, relative),
        });
    }

    let mut path = directory.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        path.push(name);
        let metadata = std::fs::symlink_metadata(&path).map_err(|source| AgentConfigError::Io {
            path: display_path(directory, &path),
            source,
        })?;
        let allowed = if components.peek().is_some() {
            metadata.is_dir()
        } else {
            metadata.is_file()
        };
        if metadata.file_type().is_symlink() || !allowed {
            return Err(AgentConfigError::NonRegularFile {
                path: display_path(directory, &path),
            });
        }
    }
    Ok(path)
}
