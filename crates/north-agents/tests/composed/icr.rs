//! Locates the ICR registry used by the composed North build.

use super::support::{R, read};
use std::path::{Path, PathBuf};

/// Digest of the ICR registry locked by the composed North revision.
pub(super) const ICR_DIGEST: &str =
    "3b1d173f69c7b0300c45cecfe8cf10d5b5234d126eb8853f0fcf4ac5c1b054f9";

#[allow(
    clippy::disallowed_methods,
    reason = "locating Cargo's own package cache; no credential or provider setting is read"
)]
fn cargo_home() -> R<PathBuf> {
    if let Some(home) = std::env::var_os("CARGO_HOME") {
        return Ok(PathBuf::from(home));
    }
    if let Some(home) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(home).join(".cargo"));
    }
    Err("cargo home".into())
}

fn locked_icr_revision(cargo_lock: &Path) -> R<String> {
    let text = read(cargo_lock)?;
    text.lines()
        .find_map(|line| {
            let source =
                line.strip_prefix("source = \"git+https://github.com/JeanVydes/ICR?rev=")?;
            source.split('#').next().map(str::to_owned)
        })
        .ok_or_else(|| "ICR revision is not in the composed lock".into())
}

/// Returns the checked-out ICR registry for the revision in the composed
/// Cargo lock.
pub(super) fn registry_of(cargo_lock: &Path) -> R<PathBuf> {
    let revision = locked_icr_revision(cargo_lock)?;
    let checkouts = cargo_home()?.join("git").join("checkouts");
    let entries = std::fs::read_dir(&checkouts)
        .map_err(|error| format!("{}: {error}", checkouts.display()))?;
    for repository in entries {
        let repository = repository?;
        if !repository.file_name().to_string_lossy().starts_with("icr-") {
            continue;
        }
        for checkout in std::fs::read_dir(repository.path())? {
            let checkout = checkout?;
            let short = checkout.file_name().to_string_lossy().into_owned();
            let registry = checkout.path().join("registry");
            if revision.starts_with(&short) && registry.is_dir() {
                return Ok(registry);
            }
        }
    }
    Err(format!("missing ICR checkout for revision {revision}").into())
}
