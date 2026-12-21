//! Symlink, file-kind, encoding and bounded-resource regressions.

use super::{R, agent, failure, host, write};
use std::fs;
use std::os::unix::fs::symlink;

#[tokio::test]
async fn symlinked_and_non_regular_entries_are_rejected() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "secret.md", "private")?;
    fs::create_dir_all(root.join("prompts"))?;
    symlink("../secret.md", root.join("prompts/link.md"))?;
    write(
        root,
        "agents/build.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\nfile = \"prompts/link.md\"\n",
    )?;
    let error = failure(root).await;
    assert!(error.contains("not a regular file"), "{error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/real.toml", &agent("real"))?;
    symlink("real.toml", root.join("agents/link.toml"))?;
    let error = failure(root).await;
    assert!(error.contains("not a regular file"), "{error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir_all(root.join("agents/directory.toml"))?;
    let error = failure(root).await;
    assert!(error.contains("not a regular file"), "{error}");
    Ok(())
}

#[tokio::test]
async fn invalid_utf8_is_rejected() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir_all(root.join("agents"))?;
    fs::write(root.join("agents/bad.toml"), [0xff_u8, 0xfe, 0xfd])?;
    let error = failure(root).await;
    assert!(error.contains("not UTF-8"), "{error}");
    Ok(())
}

#[tokio::test]
async fn bounded_resources_are_enforced() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let huge = "a".repeat(65 * 1024);
    write(
        root,
        "agents/big.toml",
        &format!("id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"{huge}\"\n"),
    )?;
    let error = failure(root).await;
    assert!(error.contains("limit exceeded"), "definition: {error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let huge = "a".repeat(256 * 1024 + 1);
    write(root, "prompts/big.md", &huge)?;
    write(
        root,
        "agents/build.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\nfile = \"prompts/big.md\"\n",
    )?;
    let error = failure(root).await;
    assert!(error.contains("limit exceeded"), "prompt: {error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    for index in 0..257 {
        write(root, &format!("agents/entry-{index}.txt"), "")?;
    }
    let error = failure(root).await;
    assert!(error.contains("limit exceeded"), "entries: {error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    for index in 0..129 {
        write(
            root,
            &format!("agents/agent-{index}.toml"),
            &agent(&format!("agent-{index}")),
        )?;
    }
    let error = failure(root).await;
    assert!(error.contains("limit exceeded"), "definitions: {error}");
    Ok(())
}

#[tokio::test]
async fn failures_publish_nothing() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/one.toml", &agent("build"))?;
    write(root, "agents/two.toml", &agent("build"))?;
    let mut bridge = host::Bridge::default();
    let result = host::initialize(root, &mut bridge).await;
    assert!(result.is_err());
    assert_eq!(bridge.published(), 0, "no partial registry is published");
    Ok(())
}
