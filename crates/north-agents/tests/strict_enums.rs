//! Strict TOML decoding for SDK enums with tag/content representation.

#![allow(clippy::expect_used, reason = "test fixtures use valid constants")]
#![cfg(feature = "native")]

#[path = "support/host.rs"]
mod host;

use std::fs;
use std::path::Path;

fn agent(extra: &str) -> String {
    format!("id = \"build\"\nname = \"Build\"\n[instructions]\ntext = \"x\"\n{extra}")
}

async fn load(root: &Path, document: &str) -> Result<(), String> {
    fs::create_dir_all(root.join("agents")).expect("agents dir");
    fs::write(root.join("agents/build.toml"), document).expect("definition");
    match host::registry(root).await {
        Ok(_) => Ok(()),
        Err(message) => Err(message),
    }
}

async fn rejects(extra: &str) {
    let temp = tempfile::tempdir().expect("tempdir");
    let result = load(temp.path(), &agent(extra)).await;
    assert!(result.is_err(), "accepted: {extra}\n{result:?}");
}

async fn accepts(extra: &str) {
    let temp = tempfile::tempdir().expect("tempdir");
    let result = load(temp.path(), &agent(extra)).await;
    assert!(result.is_ok(), "rejected: {extra}\n{result:?}");
}

#[tokio::test]
async fn reasoning_tag_content_combinations_are_strict() {
    rejects("[reasoning]\nmode = \"automatic\"\nvalue = \"high\"\n").await;
    rejects("[reasoning]\nmode = \"disabled\"\nvalue = \"high\"\n").await;
    rejects("[reasoning]\nmode = \"effort\"\nvalue = \"high\"\nbudget = 8192\n").await;
    rejects("[reasoning]\nmode = \"budget\"\nvalue = 8192\neffort = \"high\"\n").await;
    rejects("[reasoning]\nmode = \"automatic\"\nextra = 1\n").await;

    accepts("[reasoning]\nmode = \"automatic\"\n").await;
    accepts("[reasoning]\nmode = \"disabled\"\n").await;
    accepts("[reasoning]\nmode = \"effort\"\nvalue = \"high\"\n").await;
    accepts("[reasoning]\nmode = \"budget\"\nvalue = 8192\n").await;
}

#[tokio::test]
async fn tool_choice_tag_content_combinations_are_strict() {
    rejects("[generation.tool_choice]\nmode = \"auto\"\ntool = \"read\"\n").await;
    rejects("[generation.tool_choice]\nmode = \"none\"\ntool = \"read\"\n").await;
    rejects("[generation.tool_choice]\nmode = \"auto\"\nextra = 1\n").await;

    accepts("[generation.tool_choice]\nmode = \"auto\"\n").await;
    accepts("[generation.tool_choice]\nmode = \"none\"\n").await;
    accepts("[generation.tool_choice]\nmode = \"required\"\n").await;
    accepts("[generation.tool_choice]\nmode = \"tool\"\ntool = \"read\"\n").await;
}
