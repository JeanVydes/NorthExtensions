//! Operator-selected search root. All limits retain their SDK defaults.
use norte_tools::files::{FileKind, FileSystem};
use north_extension_api::ExtensionError;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    search_root: Option<PathBuf>,
}

pub(crate) async fn load(
    files: &dyn FileSystem,
    directory: &Path,
) -> Result<PathBuf, ExtensionError> {
    let path = directory.join("config.toml");
    let invalid = || ExtensionError::message("invalid filesystem config.toml");
    let root = match files.kind(&path).await.map_err(|_| invalid())? {
        FileKind::Missing => PathBuf::from("."),
        FileKind::File => {
            let bytes = files.read(&path, 64 * 1024).await.map_err(|_| invalid())?;
            let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
            let config: Config = toml::from_str(text).map_err(|_| invalid())?;
            config.search_root.unwrap_or_else(|| PathBuf::from("."))
        }
        FileKind::Directory | FileKind::Other => return Err(invalid()),
    };
    if files.kind(&root).await.map_err(|_| invalid())? != FileKind::Directory {
        return Err(ExtensionError::message(
            "filesystem search_root must name a directory",
        ));
    }
    Ok(root)
}
