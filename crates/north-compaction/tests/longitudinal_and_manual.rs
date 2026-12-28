//! Manual compaction pipeline (C9-W10), concurrent compaction conflict
//! (C9-W09), multi-compaction longitudinal history & idempotency (C9-W13,
//! C9-W14, C9-W15, C9-W28), and authorization rejection (C9-W24).

mod support;

use norte_core::Message;
use north_compaction::{CompactionConfig, CompactionEngine, ManualOutcome};
use north_conversations::{ItemId, MessageProvenance, PageLimit, ReadRequest, Wait};
use north_operation_api::{ResourceRef, Scope, ScopeCheck, StandardScope};
use std::sync::Arc;
use std::time::Duration;
use support::R;
use tokio_util::sync::CancellationToken;

fn initial_wave(first_item: ItemId) -> Vec<(ItemId, Message, MessageProvenance)> {
    let mut initial = vec![(
        first_item,
        Message::user(format!("original prompt {}", "a".repeat(600))),
        MessageProvenance::User,
    )];
    for idx in 1..6 {
        initial.push((
            ItemId::generate(),
            if idx % 2 == 0 {
                Message::user(format!("user turn {idx} {}", "b".repeat(450)))
            } else {
                Message::assistant(format!("assistant turn {idx} {}", "c".repeat(450)))
            },
            if idx % 2 == 0 {
                MessageProvenance::User
            } else {
                MessageProvenance::Model
            },
        ));
    }
    initial
}

fn expect_applied(
    outcome: &ManualOutcome,
) -> R<(
    north_conversations::SegmentId,
    north_conversations::SegmentId,
    usize,
)> {
    match outcome {
        ManualOutcome::Applied {
            from_segment,
            to_segment,
            covered_prefix_len,
            ..
        } => Ok((*from_segment, *to_segment, *covered_prefix_len)),
        ManualOutcome::Prepared { .. } => Err("expected Applied outcome".into()),
    }
}

#[tokio::test]
async fn c9_w10_w15_w28_manual_and_multiple_consecutive_compactions() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nkeep_recent_messages = 2\n[compaction.budget]\nconservative_bytes_per_token = 1\n",
    )?;
    // Use a tight model context window (2048 tokens) so the accumulated multi-wave
    // history actually exceeds the model's context window prior to compaction (C9-W28).
    let b = support::binding("default", Some(2048), Some(256))?;
    let catalog = Arc::new(support::FakeCatalog { bindings: vec![b] });
    let inference = support::FakeInference::summary("short summary", 50, 15);
    let engine = CompactionEngine::new(cfg, support::origin()?, store.clone(), catalog, inference);

    let first_item = ItemId::generate();
    let (conv, seg0) = support::seed_conversation(&store, initial_wave(first_item))?;

    // First manual compaction on idle conversation commits atomically.
    let (from_segment, seg1, covered_prefix_len) = expect_applied(
        &engine
            .compact_manual(conv, CancellationToken::new())
            .await?,
    )?;
    assert_eq!(from_segment, seg0);
    assert_ne!(seg1, seg0);
    assert_eq!(covered_prefix_len, 4);

    // C9-W13/W14: original first_item remains resolvable in predecessor segment seg0!
    let wait = Wait::new(Duration::from_secs(5));
    let old = store
        .resolve(
            north_conversations::MessageRef {
                conversation_id: conv,
                segment_id: seg0,
                item_id: first_item,
            },
            &wait,
        )?
        .ok_or("pre-compaction message must remain in predecessor segment")?;
    assert_eq!(old.provenance, MessageProvenance::User);

    // Append more messages and run a SECOND consecutive compaction (C9-W15, C9-W28).
    let head1 = store.head(conv, &wait)?.ok_or("head1 missing")?;
    let mut writer = store.acquire_writer(conv, &wait)?.ok_or("writer busy")?;
    let batch = (0..4)
        .map(|idx| north_conversations::NewMessage {
            id: ItemId::generate(),
            message: Message::user(format!("wave 2 msg {idx} {}", "d".repeat(550))),
            provenance: MessageProvenance::User,
            evidence: north_conversations::MessageEvidence::default(),
        })
        .collect();
    store.append(
        &mut writer,
        north_conversations::AppendMessages {
            operation_id: north_conversations::OperationId::generate(),
            expected: head1.version.content_revision,
            messages: batch,
        },
        &wait,
    )?;
    store.release_writer(writer)?;

    let (from2, seg2, _) = expect_applied(
        &engine
            .compact_manual(conv, CancellationToken::new())
            .await?,
    )?;
    assert_eq!(from2, seg1);
    assert_ne!(seg2, seg1);

    // Active segment now carries extension-provenance summary + kept suffix.
    let head2 = store.head(conv, &wait)?.ok_or("head2 missing")?;
    let page = store.read(
        ReadRequest {
            snapshot: head2,
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    assert_eq!(
        page.entries[0].provenance,
        MessageProvenance::Extension {
            extension: support::origin()?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    let info2 = store.segment_info(conv, seg2, &wait)?.ok_or("info2")?;
    assert_eq!(info2.metadata.previous, Some(seg1));
    let info1 = store.segment_info(conv, seg1, &wait)?.ok_or("info1")?;
    assert_eq!(info1.metadata.previous, Some(seg0));
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_w09_busy_writer_queues_manual_candidate_instead_of_clobbering() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nkeep_recent_messages = 2\nmodel_binding = \"compact-fast\"\n",
    )?;
    let b_primary = support::binding("primary", Some(4096), Some(256))?;
    let b_compact = support::binding("compact-fast", Some(4096), Some(256))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b_primary.clone(), b_compact],
    });
    let inference = support::FakeInference::summary("queued manual", 30, 10);
    let engine = CompactionEngine::new(cfg, support::origin()?, store.clone(), catalog, inference);

    let mut msgs = Vec::new();
    let mut item_ids = Vec::new();
    let mut raw_msgs = Vec::new();
    for idx in 0..6 {
        let id = ItemId::generate();
        let m = Message::user(format!("busy msg {idx} {}", "z".repeat(180)));
        item_ids.push(id);
        raw_msgs.push(m.clone());
        msgs.push((id, m, MessageProvenance::User));
    }
    let (conv, seg0) = support::seed_conversation(&store, msgs)?;

    // Hold ConversationWriter to simulate an active Agent Loop run.
    let wait = Wait::new(Duration::from_secs(5));
    let writer = store.acquire_writer(conv, &wait)?.ok_or("writer busy")?;
    let out = engine
        .compact_manual(conv, CancellationToken::new())
        .await?;
    assert!(matches!(out, ManualOutcome::Prepared { .. }));
    assert_eq!(engine.status().retained_candidates, 1);
    store.release_writer(writer)?;

    // P1 #4: queued manual candidate prepared with `model_binding = "compact-fast"`
    // is NOT spuriously invalidated when the active loop runs on `binding = "primary"`.
    let loop_req = support::make_request(conv, seg0, b_primary, raw_msgs, item_ids, None);
    let picked = engine
        .evaluate_boundary(loop_req)
        .await?
        .ok_or("expected queued manual candidate")?;
    assert_eq!(
        picked.strategy,
        north_agent_loop::ContextStrategyKind::Manual
    );
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_w24_operation_source_rejects_unauthorized_scopes() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::default();
    let catalog = Arc::new(support::FakeCatalog { bindings: vec![] });
    let inference = support::FakeInference::summary("x", 1, 1);
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inference);
    let compact_source =
        north_compaction::CompactionOperationSource::compact_source(Arc::clone(&engine))?;
    let status_source = north_compaction::CompactionOperationSource::status_source(engine)?;

    let compact_id = north_operation_api::OperationContractId {
        name: north_operation_api::ExtensionName::new("north.compaction.compact")?,
        version: north_operation_api::ContractVersion::new("0.1.0")?,
    };
    let status_id = north_operation_api::OperationContractId {
        name: north_operation_api::ExtensionName::new("north.compaction.status")?,
        version: north_operation_api::ContractVersion::new("0.1.0")?,
    };
    let wrong_name = north_operation_api::ExtensionName::new("example.other")?;
    assert!(compact_source.authorize(&ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(compact_id.clone()),
    }));
    assert!(!compact_source.authorize(&ScopeCheck {
        scope: Scope::Extension(wrong_name.clone()),
        resource: ResourceRef::Session(raep_session()),
        operation: Some(compact_id.clone()),
    }));
    assert!(!compact_source.authorize(&ScopeCheck {
        scope: Scope::Extension(compact_id.name.clone()),
        resource: ResourceRef::Server,
        operation: Some(compact_id.clone()),
    }));
    assert!(!compact_source.authorize(&ScopeCheck {
        scope: Scope::Extension(status_id.name.clone()),
        resource: ResourceRef::Session(raep_session()),
        operation: Some(status_id.clone()),
    }));
    assert!(status_source.authorize(&ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(status_id.clone()),
    }));
    assert!(!status_source.authorize(&ScopeCheck {
        scope: Scope::Extension(wrong_name),
        resource: ResourceRef::Session(raep_session()),
        operation: Some(status_id),
    }));
    assert!(!status_source.authorize(&ScopeCheck {
        scope: Scope::Extension(compact_id.name.clone()),
        resource: ResourceRef::Session(raep_session()),
        operation: Some(compact_id),
    }));
    Ok(())
}

fn raep_session() -> raep_types::SessionId {
    raep_types::SessionId::generate()
}
