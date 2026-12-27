//! Real generated daemon, RAEP client, provider transport and persisted restart.
use super::support::R;
use super::{
    daemon,
    loop_client::{active, attach, connect, invoke, observe},
    loop_setup::{Witness, prepare},
};
use north_conversations::{ConversationId, ConversationStore, PageLimit, ReadRequest, Wait};
use north_conversations_jsonl::{StorageConfig, storage::jsonl::JsonlStore};
use std::fs::write;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

pub(super) fn entries(
    root: &Path,
    conversation: &str,
) -> R<Vec<north_conversations::MessageEntry>> {
    let store = JsonlStore::open(root, StorageConfig::default())?;
    let wait = Wait::new(Duration::from_secs(5));
    let snapshot = store
        .head(ConversationId::from_str(conversation)?, &wait)?
        .ok_or("missing history")?;
    let page = store.read(
        ReadRequest {
            snapshot,
            after: None,
            limit: PageLimit::new(64)?,
        },
        &wait,
    )?;
    Ok(page.entries)
}

fn history(root: &Path, conversation: &str) -> R<Vec<norte_core::Message>> {
    Ok(entries(root, conversation)?
        .into_iter()
        .map(|entry| entry.message)
        .collect())
}

fn verify_first(witness: &Witness, conversations: &Path, tool: &Path, conversation: &str) -> R {
    let stored = entries(conversations, conversation)?;
    assert!(
        stored.iter().any(|entry| {
            entry
                .message
                .tool_calls()
                .iter()
                .any(|call| call.continuity.is_some())
                && entry.evidence.continuity.is_some()
        }),
        "native tool-call continuity must carry host evidence"
    );
    assert!(
        stored.iter().any(|entry| entry
            .evidence
            .disclosures
            .iter()
            .any(|disclosure| disclosure
                .tool
                .as_ref()
                .is_some_and(|tool| tool.extension.as_str() == "example.tool-provider-a")))
    );
    let messages = history(conversations, conversation)?;
    assert_eq!(messages.len(), 4);
    let call = messages
        .iter()
        .flat_map(|m| m.tool_calls())
        .next()
        .ok_or("missing native call")?;
    let result = messages
        .iter()
        .flat_map(|m| &m.parts)
        .find_map(|p| match p {
            norte_core::Part::ToolResult(r) => Some(r),
            _ => None,
        })
        .ok_or("missing native result")?;
    assert_eq!(call.call_id, result.call_id);
    assert!(messages.iter().any(|m| {
        m.origin
            .as_ref()
            .is_some_and(|o| o.finish_reason == norte_core::FinishReason::ToolCalls)
    }));
    assert_eq!(
        std::fs::read_to_string(tool.join("effect.txt"))?,
        "effect\n"
    );
    let requests = witness.requests()?;
    assert_eq!(requests.len(), 2);
    let [first, second] = requests.as_slice() else {
        return Err("expected two witness requests".into());
    };
    assert_eq!(first.model, "fixture-chat");
    assert!(
        second
            .messages
            .iter()
            .any(|m| m.role == "tool" && m.text() == Some("witness-result"))
    );
    Ok(())
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "sequential real-daemon witness shares one compiled northd binary across W01-W12"
)]
async fn composed_loop_executes_through_raep_and_reopens_after_process_restart() -> R {
    let (_temp, _dir, witness, instance, executable, config_path) = prepare()?;
    let mut process = daemon::spawn(&executable, &config_path)?;
    let address = process.ready_address()?;
    let consumer = instance.extension_dir(&north_extension_api::ExtensionId::new(
        "example.loop-consumer",
    )?);
    let conversation = std::fs::read_to_string(consumer.join("conversation.txt"))?;
    let conversation_b = std::fs::read_to_string(consumer.join("conversation_b.txt"))?;
    let conversation_ext = std::fs::read_to_string(consumer.join("conversation_ext.txt"))?;
    let conversation_rec = std::fs::read_to_string(consumer.join("conversation_rec.txt"))?;
    let tool = instance.extension_dir(&north_extension_api::ExtensionId::new(
        "example.tool-provider-a",
    )?);
    write(tool.join("conversation.txt"), &conversation)?;
    let conversations = instance.extension_dir(&north_extension_api::ExtensionId::new(
        "north.conversations",
    )?);
    let mut client = connect(address).await?;
    let binding = attach(&mut client).await?;
    super::shell_witness::exercise(address).await?;
    let outcome = invoke(&mut client, &binding, &conversation, "find needle").await?;
    assert_eq!(outcome.termination, "completed");
    assert_eq!(outcome.inferences, 2);
    assert_eq!(outcome.tool_calls, 1);
    let page = observe(&mut client, &binding, &outcome.execution).await?;
    assert_eq!(page.phase, "terminal");
    assert!(page.events.iter().any(|e| e.event == "inference-started"));
    assert!(page.events.iter().any(|e| e.event == "tool-settled"));
    assert!(page.events.iter().any(|e| e.event == "terminal"));
    assert!(
        active(&mut client, &binding, &conversation)
            .await?
            .execution
            .is_none()
    );
    verify_first(&witness, &conversations, &tool, &conversation)?;
    let mut second_client = connect(address).await?;
    let other = attach(&mut second_client).await?;
    assert_ne!(binding.session, other.session);
    assert!(
        super::loop_client::await_exec(&mut second_client, &other, &outcome.execution)
            .await
            .is_err()
    );
    assert!(
        super::loop_client::observe(&mut second_client, &other, &outcome.execution)
            .await
            .is_err()
    );
    assert_eq!(
        invoke(&mut second_client, &other, &conversation, "another turn")
            .await?
            .termination,
        "completed"
    );
    second_client.shutdown().await?;
    client.shutdown().await?;
    super::witness_suite::run_primary_witnesses(
        address,
        &conversations,
        &tool,
        &conversation,
        &conversation_b,
        &conversation_rec,
    )
    .await?;
    assert!(process.terminate()?.success());
    let mut restarted = daemon::spawn(&executable, &config_path)?;
    let mut client = connect(restarted.ready_address()?).await?;
    let binding = attach(&mut client).await?;
    assert_eq!(
        invoke(&mut client, &binding, &conversation, "after restart")
            .await?
            .termination,
        "completed"
    );
    client.shutdown().await?;
    assert!(restarted.terminate()?.success());
    super::witness_suite_ext::run_secondary_witnesses(
        &executable,
        &config_path,
        &instance,
        &conversations,
        &consumer,
        &conversation,
        &conversation_b,
        &conversation_ext,
    )
    .await?;
    let requests = witness.requests()?;
    assert!(requests.len() >= 10);
    assert!(
        requests
            .iter()
            .any(|r| r.messages.iter().any(|m| m.text() == Some("answer-2")))
    );
    assert_eq!(
        std::fs::read_to_string(tool.join("effect.txt"))?,
        "effect\n"
    );
    assert!(!instance.root().join("continuity.json").exists());
    let key = instance.root().join("continuity-signing.key");
    let mut bytes = std::fs::read(&key)?;
    let byte = bytes.first_mut().ok_or("empty signing key")?;
    *byte ^= 1;
    // A malformed key must fail startup. A different valid key would instead
    // invalidate previously issued proofs.
    bytes.pop();
    std::fs::write(key, bytes)?;
    let mut tampered = daemon::spawn(&executable, &config_path)?;
    assert!(
        tampered.ready_address().is_err(),
        "malformed signing key accepted"
    );
    Ok(())
}
