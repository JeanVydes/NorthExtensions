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
            std::fs::rename(&target, directory.path().join("renamed")).expect("rename pinned file");
            std::os::unix::fs::symlink(&replacement, &target).expect("replace name");
        }
        true
    })?;
    assert_eq!(read, b"inside");
    Ok(())
}
