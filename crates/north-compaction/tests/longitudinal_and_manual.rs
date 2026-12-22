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
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn c9_w10_w15_w28_manual_and_multiple_consecutive_compactions() {
    let ts = support::open_store().await;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml("[compaction]\nkeep_recent_messages = 2\n").unwrap();
    let b = support::binding("default", Some(4096), Some(256));
    let catalog = Arc::new(support::FakeCatalog { bindings: vec![b] });
    let inference = support::FakeInference::summary("short summary", 50, 15);
    let engine = CompactionEngine::new(cfg, support::origin(), store.clone(), catalog, inference);

    let first_item = ItemId::generate();
    let mut initial = vec![(
        first_item,
        Message::user(format!("original prompt {}", "a".repeat(300))),
        MessageProvenance::User,
    )];
    for idx in 1..6 {
        initial.push((
            ItemId::generate(),
            if idx % 2 == 0 {
                Message::user(format!("user turn {idx} {}", "b".repeat(200)))
            } else {
                Message::assistant(format!("assistant turn {idx} {}", "c".repeat(200)))
            },
            if idx % 2 == 0 {
                MessageProvenance::User
            } else {
                MessageProvenance::Model
            },
        ));
    }
    let (conv, seg0) = support::seed_conversation(&store, initial);

    // First manual compaction on idle conversation commits atomically.
    let out1 = engine
        .compact_manual(conv, CancellationToken::new())
        .await
        .unwrap();
    let ManualOutcome::Applied {
        from_segment,
        to_segment: seg1,
        covered_prefix_len,
        ..
    } = out1
    else {
        panic!("expected Applied outcome on idle conversation");
    };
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
        )
        .unwrap()
        .expect("pre-compaction message must remain in predecessor segment");
    assert_eq!(old.provenance, MessageProvenance::User);

    // Append more messages and run a SECOND consecutive compaction (C9-W15, C9-W28).
    let head1 = store.head(conv, &wait).unwrap().unwrap();
    let mut writer = store.acquire_writer(conv, &wait).unwrap().unwrap();
    let mut batch = Vec::new();
    for idx in 0..4 {
        batch.push(north_conversations::NewMessage {
            id: ItemId::generate(),
            message: Message::user(format!("wave 2 msg {idx} {}", "d".repeat(200))),
            provenance: MessageProvenance::User,
            evidence: Default::default(),
        });
    }
    store
        .append(
            &mut writer,
            north_conversations::AppendMessages {
                operation_id: north_conversations::OperationId::generate(),
                expected: head1.version.content_revision,
                messages: batch,
            },
            &wait,
        )
        .unwrap();
    store.release_writer(writer).unwrap();

    let out2 = engine
        .compact_manual(conv, CancellationToken::new())
        .await
        .unwrap();
    let ManualOutcome::Applied {
        from_segment: from2,
        to_segment: seg2,
        ..
    } = out2
    else {
        panic!("expected second Applied");
    };
    assert_eq!(from2, seg1);
    assert_ne!(seg2, seg1);

    // Active segment now carries extension-provenance summary + kept suffix.
    let head2 = store.head(conv, &wait).unwrap().unwrap();
    let page = store
        .read(
            ReadRequest {
                snapshot: head2,
                after: None,
                limit: PageLimit::new(32).unwrap(),
            },
            &wait,
        )
        .unwrap();
    assert_eq!(
        page.entries[0].provenance,
        MessageProvenance::Extension(support::origin())
    );
    // Predecessor walk reaches seg0 -> first_item across 2 compactions!
    let info2 = store.segment_info(conv, seg2, &wait).unwrap().unwrap();
    assert_eq!(info2.metadata.previous, Some(seg1));
    let info1 = store.segment_info(conv, seg1, &wait).unwrap().unwrap();
    assert_eq!(info1.metadata.previous, Some(seg0));
    engine.shutdown().await;
}

#[tokio::test]
async fn c9_w09_busy_writer_queues_manual_candidate_instead_of_clobbering() {
    let ts = support::open_store().await;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nkeep_recent_messages = 2\nmodel_binding = \"compact-fast\"\n",
    )
    .unwrap();
    let b_primary = support::binding("primary", Some(4096), Some(256));
    let b_compact = support::binding("compact-fast", Some(4096), Some(256));
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b_primary.clone(), b_compact],
    });
    let inference = support::FakeInference::summary("queued manual", 30, 10);
    let engine = CompactionEngine::new(cfg, support::origin(), store.clone(), catalog, inference);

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
    let (conv, seg0) = support::seed_conversation(&store, msgs);

    // Hold ConversationWriter to simulate an active Agent Loop run.
    let wait = Wait::new(Duration::from_secs(5));
    let writer = store.acquire_writer(conv, &wait).unwrap().unwrap();
    let out = engine
        .compact_manual(conv, CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(out, ManualOutcome::Prepared { .. }));
    assert_eq!(engine.status().retained_candidates, 1);
    store.release_writer(writer).unwrap();

    // P1 #4: queued manual candidate prepared with `model_binding = "compact-fast"`
    // is NOT spuriously invalidated when the active loop runs on `binding = "primary"`.
    let loop_req = support::make_request(conv, seg0, b_primary, raw_msgs, item_ids, None);
    let picked = engine.evaluate_boundary(loop_req).await.unwrap();
    assert!(picked.is_some());
    assert_eq!(
        picked.unwrap().strategy,
        north_agent_loop::ContextStrategyKind::Manual
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn c9_w24_operation_source_rejects_unauthorized_scopes() {
    let ts = support::open_store().await;
    let store = ts.store;
    let cfg = CompactionConfig::default();
    let catalog = Arc::new(support::FakeCatalog { bindings: vec![] });
    let inference = support::FakeInference::summary("x", 1, 1);
    let engine = CompactionEngine::new(cfg, support::origin(), store, catalog, inference);
    let source = north_compaction::CompactionOperationSource::source(engine).unwrap();

    let compact_id = north_operation_api::OperationContractId {
        name: north_operation_api::ExtensionName::new("north.compaction.compact").unwrap(),
        version: north_operation_api::ContractVersion::new("0.1.0").unwrap(),
    };
    let wrong_name = north_operation_api::ExtensionName::new("example.other").unwrap();
    // Discover on Server is allowed.
    assert!(source.authorize(&ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(compact_id.clone()),
    }));
    // Wrong extension scope denied.
    assert!(!source.authorize(&ScopeCheck {
        scope: Scope::Extension(wrong_name),
        resource: ResourceRef::Session(raep_session()),
        operation: Some(compact_id.clone()),
    }));
    // Server-scoped mutate denied.
    assert!(!source.authorize(&ScopeCheck {
        scope: Scope::Extension(compact_id.name.clone()),
        resource: ResourceRef::Server,
        operation: Some(compact_id),
    }));
}

fn raep_session() -> raep_types::SessionId {
    raep_types::SessionId::generate()
}
