//! Locates the ICR registry used by the composed North build.

use super::support::R;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Digest of the ICR registry locked by the composed North revision.
pub(super) const ICR_DIGEST: &str =
    "3b1d173f69c7b0300c45cecfe8cf10d5b5234d126eb8853f0fcf4ac5c1b054f9";

#[derive(serde::Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(serde::Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
}

/// Reads the generated project's locked metadata and returns the registry
/// directory of the ICR checkout Cargo used.
pub(super) fn registry_of(project: &Path) -> R<PathBuf> {
    let output = Command::new("cargo")
        .arg("metadata")
        .arg("--format-version")
        .arg("1")
        .arg("--frozen")
        .arg("--manifest-path")
        .arg(project.join("Cargo.toml"))
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "composed metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout)?;
    let icr = metadata
        .packages
        .into_iter()
        .find(|package| package.name == "icr")
        .ok_or("icr package is not in the composed graph")?;
    let registry = icr
        .manifest_path
        .ancestors()
        .nth(3)
        .ok_or("unexpected icr layout")?
        .join("registry");
    if !registry.is_dir() {
        return Err(format!("missing ICR registry at {}", registry.display()).into());
    }
    Ok(registry)
}
