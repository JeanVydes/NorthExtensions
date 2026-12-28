//! End-to-end integration test proving `north-agent-loop` delivers 100% of
//! correlated `ToolNotification`s with host-authenticated extension provenance,
//! deduplicates replays, and denies unauthorized notification providers.
#![cfg(feature = "native")]
#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Integration test derives tool schema and constructs empty JSON arguments"
)]

#[path = "tool_notifications/fixture.rs"]
mod fixture;
#[path = "tool_notifications/hosts.rs"]
mod hosts;
mod support;

use fixture::{ALLOWED, DENIED, Notifier};
use hosts::boot_host;
use norte_core::{Message, Role};
use north_agent_loop::{DeliveryPolicy, InputId, SubmitRequest, WakePolicy};
use north_conversations::{
    ConversationId, ConversationName, ConversationStore, CreateConversation, ItemId,
    MessageProvenance, OperationId, PageLimit, ReadRequest, Wait,
};
use north_conversations_jsonl::{StorageBackend, StorageConfig, storage::jsonl::JsonlStore};
use north_extension_api::ExtensionId;
use std::collections::BTreeSet;
use std::num::{NonZeroU64, NonZeroUsize};
use std::str::FromStr;
use std::time::Duration;
use support::R;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn read_notes(
    store: &JsonlStore,
    conv: ConversationId,
    expected: &MessageProvenance,
) -> R<Vec<String>> {
    let wait = Wait::new(Duration::from_secs(5));
    let snap = store.head(conv, &wait)?.ok_or("missing head")?;
    let page = store.read(
        ReadRequest {
            snapshot: snap,
            after: None,
            limit: PageLimit::new(64)?,
        },
        &wait,
    )?;
    Ok(page
        .entries
        .into_iter()
        .filter_map(|e| {
            assert!(!e.message.text().contains("unauthorized-note"));
            (e.provenance == *expected && e.message.role == Role::User)
                .then(|| e.message.text().clone())
        })
        .collect())
}

#[tokio::test]
async fn notifications_deliver_reliably_dedup_and_enforce_authority() -> R {
    let allowed = ALLOWED.get_or_init(Notifier::new).clone();
    let denied = DENIED.get_or_init(Notifier::new).clone();
    let temp = tempfile::tempdir()?;
    let (running, consumer_dir, conv_dir) = boot_host(&temp).await?;
    let store = JsonlStore::open(
        &conv_dir,
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
        },
    )?;
    let conv = ConversationId::generate();
    store.create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: ConversationName::new("notify-test")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let loop_svc = support::consumer::take_service(&consumer_dir)?;
    let _ = loop_svc
        .run(
            SubmitRequest {
                conversation: conv,
                agent: None,
                model_override: None,
                reasoning_override: None,
                input: InputId::generate(),
                operation: OperationId::generate(),
                item: ItemId::generate(),
                message: Message::user("start"),
                delivery: DeliveryPolicy::Submit,
                wake: WakePolicy::WakeIfIdle,
            },
            CancellationToken::new(),
        )
        .await?;
    let correlation = allowed
        .captured()
        .ok_or("ping did not capture correlation")?;
    let first_id = Uuid::now_v7();
    allowed.emit(first_id, correlation, "job-note-0");
    allowed.emit(first_id, correlation, "job-note-0");
    for i in 1..5 {
        allowed.emit(Uuid::now_v7(), correlation, &format!("job-note-{i}"));
    }
    denied.emit(Uuid::now_v7(), correlation, "unauthorized-note");
    let expected = MessageProvenance::Extension {
        extension: ExtensionId::from_str("example.allowed-notifier")?,
        visibility: north_conversations::ExtensionVisibility::UserVisible,
    };
    for _ in 0..100 {
        if read_notes(&store, conv, &expected)?.len() >= 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Wait briefly to ensure any duplicate replay would have been committed too.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let final_notes = read_notes(&store, conv, &expected)?;
    assert_eq!(
        final_notes.len(),
        5,
        "duplicate replay persisted: {final_notes:?}"
    );
    let unique: BTreeSet<&str> = final_notes.iter().map(String::as_str).collect();
    assert_eq!(
        unique.len(),
        5,
        "expected 5 unique notifications: {final_notes:?}"
    );
    let initial_drops = loop_svc.dropped_notifications()?;
    assert_eq!(initial_drops.consumer, 0);
    assert_eq!(initial_drops.provider, 0);
    // Deliberately emit with an unknown correlation and verify the real consumer
    // drop counter is observable through the host-resolved ScopedAgentLoop.
    allowed.emit(
        Uuid::now_v7(),
        norte_core::CorrelationId::new(),
        "unknown-cid",
    );
    let mut saw_drop = false;
    for _ in 0..80 {
        if loop_svc.dropped_notifications()?.consumer >= 1 {
            saw_drop = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_drop,
        "ScopedAgentLoop must expose real consumer drop count"
    );
    running.shutdown().await?;
    Ok(())
}
