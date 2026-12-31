//! Full official composition: agents, conversations, filesystem, shell,
//! compaction and agent loop through one real composed daemon.
#![cfg(feature = "native")]
#![allow(
    dead_code,
    unused_imports,
    reason = "shares composed/ test helper modules with composed_host"
)]

#[path = "composed/agent_binding.rs"]
mod agent_binding;
#[path = "composed/config.rs"]
mod config;
#[path = "composed/conversations.rs"]
mod conversations;
#[path = "composed/daemon.rs"]
mod daemon;
#[path = "composed/fixtures.rs"]
mod fixtures;
#[path = "composed/icr.rs"]
mod icr;
#[path = "composed/loop_setup.rs"]
mod loop_setup;
#[path = "composed/production.rs"]
mod production;
#[path = "composed/repl_contracts_e2e.rs"]
mod repl_contracts_e2e;
#[path = "composed/shell_client.rs"]
mod shell_client;
#[path = "composed/support.rs"]
mod support;

use conversations::{ReadInput, ReadOutput};
use norte_core::{Part, Role};
use north_conversations::contract::MessageProvenanceWire;
use north_extension_host::commands::SyncOutcome;
use north_extension_host::{artifact, lockfile};
use production::{
    Empty, Outcome, RunInput, ShellList, ShellListInput, base_config, extension_configs, returned,
};
use support::{R, prepare_repository, private_tempdir, root, sync};

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "sequential full production composition witness"
)]
async fn composed_production_composition_exercises_official_extensions() -> R {
    let (_tmp, dir) = private_tempdir()?;
    std::fs::create_dir_all(dir.join("workspace"))?;
    let witness = loop_setup::Witness::start(&dir)?;
    let (repo, rev) = prepare_repository(&dir)?;
    let config_path = dir.join("north.toml");
    base_config(&config_path, &repo, &rev)?;
    let instance = root(&config_path)?;
    extension_configs(&instance, &dir)?;
    assert!(matches!(sync(&config_path)?, SyncOutcome::Built { .. }));
    let lock = lockfile::load(&instance.lockfile())?;
    let digest = lock.artifact().ok_or("artifact")?.digest();
    let executable = artifact::path_for(&instance, lock.composition(), digest);
    let registry = icr::registry_of(&artifact::cargo_lock_path_for(
        &instance,
        lock.composition(),
        digest,
    ))?;
    production::append_provider(&config_path, &registry, witness.address)?;
    let mut process = daemon::spawn(&executable, &config_path)?;
    let address = process.ready_address()?;
    let mut client = production::connect(address).await?;
    let binding = production::attach(&mut client).await?;

    // Conversations are created and read over RAEP, independent of the RAEP session.
    let conversation = Box::pin(conversations::verify(address, &mut client, &binding)).await?;

    // Full agent turn exercising native Filesystem write/read/edit/search tools.
    let outcome: Outcome = returned(
        &mut client,
        &binding,
        "north.agent-loop.execute",
        "0.3.0",
        RunInput {
            action: "run",
            conversation: &conversation,
            task: "inspect the workspace",
        },
    )
    .await?;
    assert_eq!(outcome.termination, "completed");
    assert_eq!(outcome.inferences, 5);
    assert_eq!(outcome.tool_calls, 4);
    assert_eq!(
        std::fs::read_to_string(dir.join("workspace/state.txt"))?,
        "phase beta\n"
    );

    // A second turn continues the persisted conversation and reads its history.
    let outcome: Outcome = returned(
        &mut client,
        &binding,
        "north.agent-loop.execute",
        "0.3.0",
        RunInput {
            action: "run",
            conversation: &conversation,
            task: "continue",
        },
    )
    .await?;
    assert_eq!(outcome.termination, "completed");
    let history: ReadOutput = returned(
        &mut client,
        &binding,
        "north.conversations.read",
        "0.2.0",
        ReadInput {
            conversation: &conversation,
        },
    )
    .await?;
    assert!(history.entries.iter().any(|entry| {
        entry.message.role == Role::Assistant && entry.provenance == MessageProvenanceWire::Model
    }));
    assert!(history.entries.iter().any(|entry| {
        entry.message.role == Role::Tool
            && matches!(entry.provenance, MessageProvenanceWire::Extension { .. })
            && entry.message.parts.iter().any(|part| {
                matches!(
                    part,
                    Part::ToolResult(result)
                        if !result.is_error
                            && result.parts.iter().any(|nested| matches!(
                                nested,
                                Part::Text(text) if !text.text.is_empty()
                            ))
                )
            })
    }));
    for name in ["write", "read", "edit", "search"] {
        assert!(
            history.entries.iter().any(|entry| {
                entry.message.parts.iter().any(|part| {
                    matches!(
                        part,
                        Part::ToolCall(call) if call.name.as_str() == name
                    )
                })
            }),
            "missing tool call {name}"
        );
    }
    assert!(history.entries.iter().any(|entry| {
        entry
            .message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Text(text) if !text.text.is_empty()))
    }));

    // The same composition exposes Shell/PTY and Compaction operations.
    let shell: ShellList = returned(
        &mut client,
        &binding,
        "north.shell.query",
        "0.1.0",
        ShellListInput {
            action: "list",
            limit: 4,
        },
    )
    .await?;
    assert_eq!(shell.kind, "list");
    assert!(shell.jobs.is_empty());
    let status: production::CompactionStatus = returned(
        &mut client,
        &binding,
        "north.compaction.status",
        "0.1.0",
        Empty {},
    )
    .await?;
    assert_eq!(status.compactions_applied, 0);
    let compacted: production::CompactOutput = returned(
        &mut client,
        &binding,
        "north.compaction.compact",
        "0.1.0",
        production::CompactInput {
            conversation: &conversation,
        },
    )
    .await?;
    assert_eq!(compacted.status, "applied");
    let status_after: production::CompactionStatus = returned(
        &mut client,
        &binding,
        "north.compaction.status",
        "0.1.0",
        Empty {},
    )
    .await?;
    assert_eq!(status_after.compactions_applied, 1);

    client.shutdown().await?;

    // End-to-end session agent-binding checks against the same composed daemon.
    agent_binding::verify(address, &dir).await?;
    repl_contracts_e2e::verify(address, &dir).await?;

    let exit = process.terminate()?;
    assert!(exit.success(), "daemon exit status: {exit}");
    Ok(())
}
