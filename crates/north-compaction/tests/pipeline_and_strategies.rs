//! Deterministic strategy, invalidation, tool-pairing, and continuity tests
//! (`C9-W02`..`W08`, `W11`, `W12`, `W16`, `W25`).

mod support;

use norte_core::{CallId, Message, Part, Role, TextPart, ToolCallPart, ToolResultPart};
use north_agent_loop::{ContextManager, ContextStrategyKind};
use north_compaction::{CompactionConfig, CompactionEngine, ManagedContext};
use north_conversations::{ConversationId, ItemId, MessageProvenance, SegmentId};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::R;
use tokio::sync::Notify;

fn history_messages(count: usize, repeat: usize) -> (Vec<Message>, Vec<ItemId>) {
    let mut msgs = Vec::with_capacity(count);
    let mut ids = Vec::with_capacity(count);
    for idx in 0..count {
        let body = format!("turn-{idx} {}", "x".repeat(repeat));
        msgs.push(if idx % 2 == 0 {
            Message::user(body)
        } else {
            Message::assistant(body)
        });
        ids.push(ItemId::generate());
    }
    (msgs, ids)
}

#[tokio::test]
async fn c9_w02_boundary_compaction_preserves_policy_and_suffix_and_usage() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"boundary\"\nkeep_recent_messages = 2\n\
         [compaction.boundary]\ntrigger_at = 0.80\n",
    )?;
    let b = support::binding("default", Some(1000), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let inference = support::FakeInference::summary("condensed summary", 90, 20);
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inference.clone());
    let mgr = ManagedContext::new(Arc::clone(&engine));

    let conv = ConversationId::generate();
    let seg = SegmentId::root(conv);
    let (mut msgs, mut ids) = history_messages(6, 100);
    msgs.insert(0, Message::developer("Stay concise."));
    ids.insert(0, ItemId::generate());
    let usage = support::usage(Some(800), Some(20));
    let req = support::make_request(conv, seg, b, msgs, ids, Some(usage));
    let transition = mgr.prepare(req).await?.ok_or("expected transition")?;
    assert_eq!(transition.strategy, ContextStrategyKind::Boundary);
    assert_eq!(transition.covered_prefix_len, 5);
    assert_eq!(transition.replacement.len(), 2);
    assert_eq!(transition.replacement[0].message.role, Role::Developer);
    assert_eq!(
        transition.replacement[1].provenance,
        MessageProvenance::Extension {
            extension: support::origin()?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    let cu = transition
        .compaction_usage
        .ok_or("expected compaction usage")?;
    assert_eq!((cu.input_tokens, cu.output_tokens), (Some(90), Some(20)));
    mgr.notify_applied(conv, transition.operation_id, transition.successor)
        .await;
    let st = engine.status();
    assert_eq!(st.compactions_applied, 1);
    assert_eq!(st.compaction_usage.input_tokens, Some(90));
    assert_eq!(inference.calls.load(Ordering::SeqCst), 1);
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_w03_w04_w05_w06_w07_background_seamless_and_suffix_preservation() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"background\"\nkeep_recent_messages = 2\n\
         [compaction.background]\nprepare_at = 0.70\napply_at = 0.90\n",
    )?;
    let b = support::binding("default", Some(1150), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let gate = Arc::new(Notify::new());
    let inference = support::FakeInference::gated("bg summary", Arc::clone(&gate));
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inference.clone());

    let conv = ConversationId::generate();
    let seg = SegmentId::root(conv);
    let (mut msgs, mut ids) = history_messages(6, 80);

    let req75 = support::make_request(
        conv,
        seg,
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(750), None)),
    );
    assert!(engine.evaluate_boundary(req75).await?.is_none());
    tokio::time::timeout(Duration::from_secs(2), inference.entered.notified()).await?;
    assert_eq!(engine.status().active_preparations, 1);

    msgs.push(Message::user("appended during prep 1"));
    ids.push(ItemId::generate());
    msgs.push(Message::assistant("appended during prep 2"));
    ids.push(ItemId::generate());
    let req82 = support::make_request(
        conv,
        seg,
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(820), None)),
    );
    assert!(engine.evaluate_boundary(req82).await?.is_none());
    assert_eq!(inference.calls.load(Ordering::SeqCst), 1);

    gate.notify_waiters();
    for _ in 0..50 {
        if engine.status().retained_candidates == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(engine.status().retained_candidates, 1);

    let req92 = support::make_request(
        conv,
        seg,
        b,
        msgs,
        ids,
        Some(support::usage(Some(920), None)),
    );
    let applied = engine
        .evaluate_boundary(req92)
        .await?
        .ok_or("expected bg transition")?;
    assert_eq!(applied.strategy, ContextStrategyKind::Background);
    assert_eq!(applied.covered_prefix_len, 4);
    assert_eq!(inference.calls.load(Ordering::SeqCst), 1);
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_w08_rejects_stale_candidate_when_prefix_changes() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"background\"\nkeep_recent_messages = 2\n\
         [compaction.background]\nprepare_at = 0.70\napply_at = 0.90\nfallback = \"fail\"\n",
    )?;
    let b = support::binding("default", Some(1150), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let inference = support::FakeInference::summary("ok summary", 10, 5);
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inference);

    let conv = ConversationId::generate();
    let seg = SegmentId::root(conv);
    let (mut msgs, ids) = history_messages(6, 80);
    let req75 = support::make_request(
        conv,
        seg,
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(750), None)),
    );
    assert!(engine.evaluate_boundary(req75).await?.is_none());
    for _ in 0..50 {
        if engine.status().retained_candidates == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    msgs[0] = Message::user("tampered prefix");
    let req95 = support::make_request(
        conv,
        seg,
        b,
        msgs,
        ids,
        Some(support::usage(Some(950), None)),
    );
    assert!(engine.evaluate_boundary(req95).await.is_err());
    assert_eq!(engine.status().candidates_invalidated, 1);
    assert_eq!(engine.status().fallbacks_executed, 1);
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_w11_c9_w16_boundary_never_splits_tool_call_and_strips_continuity() -> R {
    let call_id = CallId::new();
    let token = norte_core::ContinuityToken::new(
        norte_core::WireFamily::new("test.wire")?,
        norte_core::ContinuityScope::Any,
        1,
        vec![1, 2, 3],
    );
    let msgs = vec![
        Message::user("first"),
        Message::new(
            Role::Assistant,
            vec![Part::Text(TextPart {
                text: "hi".into(),
                citations: Vec::new(),
                continuity: Some(token),
            })],
        ),
        Message::new(
            Role::Assistant,
            vec![Part::ToolCall(ToolCallPart {
                call_id,
                name: "read".parse()?,
                arguments: serde_json::from_str("{}")?,
                continuity: None,
            })],
        ),
        Message::tool(vec![ToolResultPart::text(call_id, "contents")]),
        Message::user("recent"),
    ];
    let boundary = north_compaction::select_boundary(&msgs, 2).ok_or("expected boundary")?;
    assert_eq!(boundary.covered_prefix_len, 2);
    let mut stripped = msgs[1].clone();
    north_compaction::strip_message_continuity(&mut stripped);
    assert!(matches!(&stripped.parts[0], Part::Text(t) if t.continuity.is_none()));
    Ok(())
}
