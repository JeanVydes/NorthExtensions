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
    assert!(error.contains("agents/big.toml"), "definition: {error}");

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
    assert!(error.contains("prompts/big.md"), "prompt: {error}");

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

#[tokio::test]
async fn prompt_paths_require_a_file_below_prompts() -> R {
    for path in ["prompts", "prompts/", "prompts/./a.md"] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        write(
            root,
            "agents/build.toml",
            &format!("id = \"build\"\nname = \"Build\"\n[instructions]\nfile = \"{path}\"\n"),
        )?;
        let error = failure(root).await;
        assert!(
            error.contains("invalid agent instructions path"),
            "{path}: {error}"
        );
    }

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "prompts", "not a directory")?;
    write(
        root,
        "agents/build.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\nfile = \"prompts/a.md\"\n",
    )?;
    let error = failure(root).await;
    assert!(error.contains("not a regular file"), "{error}");

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/build.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\nfile = \"prompts/a.md\"\n",
    )?;
    let error = failure(root).await;
    assert!(error.contains("I/O failed"), "{error}");
    Ok(())
}

#[tokio::test]
async fn aggregate_read_budget_is_enforced() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let prompt = "a".repeat(256 * 1024);
    write(root, "prompts/shared.md", &prompt)?;
    for index in 0..65 {
        write(
            root,
            &format!("agents/agent-{index}.toml"),
            &format!(
                "id = \"agent-{index}\"\nname = \"Agent\"\n[instructions]\nfile = \"prompts/shared.md\"\n"
            ),
        )?;
    }
    let error = failure(root).await;
    assert!(error.contains("limit exceeded"), "{error}");
    Ok(())
}

#[tokio::test]
async fn diagnostics_identify_the_defective_file_without_private_content() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/alpha.toml", &agent("alpha"))?;
    write(
        root,
        "agents/middle.toml",
        "id = \"Not Valid\"\nname = \"Middle\"\n[instructions]\ntext = \"PRIVATE MIDDLE INSTRUCTION\"\n",
    )?;
    write(root, "agents/zeta.toml", &agent("zeta"))?;
    let error = failure(root).await;
    assert!(error.contains("agents/middle.toml"), "{error}");
    assert!(!error.contains("agents/alpha.toml"), "{error}");
    assert!(!error.contains("agents/zeta.toml"), "{error}");
    assert!(!error.contains("PRIVATE MIDDLE INSTRUCTION"), "{error}");
    assert!(!error.contains("Not Valid"), "{error}");
    let absolute = root.to_str().ok_or("root path")?;
    assert!(!error.contains(absolute), "{error}");
    Ok(())
}

#[tokio::test]
async fn syntax_diagnostics_report_line_and_column() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/broken.toml", "id = \"build\"\nname = \n")?;
    let error = failure(root).await;
    assert!(error.contains("agents/broken.toml:2:"), "{error}");
    Ok(())
}

#[tokio::test]
async fn diagnostics_escape_control_characters_in_paths() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(root, "agents/bad\nname.toml", "id = \n")?;
    let error = failure(root).await;
    assert!(error.contains("bad\\nname.toml"), "{error}");
    assert_eq!(error.lines().count(), 1, "{error}");
    Ok(())
}

#[tokio::test]
async fn unknown_field_names_are_escaped() -> R {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    write(
        root,
        "agents/build.toml",
        "id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n[generation]\n\"bad\\nkey\" = 0.2\n",
    )?;
    let error = failure(root).await;
    assert!(
        error.contains("unknown agent configuration field"),
        "{error}"
    );
    assert!(error.contains("bad\\nkey"), "{error}");
    assert_eq!(error.lines().count(), 1, "{error}");
    Ok(())
}
