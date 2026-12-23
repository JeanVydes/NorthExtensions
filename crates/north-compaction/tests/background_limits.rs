//! Fallback, cancellation isolation, clean shutdown, bounded concurrency,
//! inference failure, and anti-storm cooldown tests (`C9-W18`..`W23`, `W27`).

mod support;

use norte_core::Message;
use north_compaction::{BackgroundFallback, CompactionConfig, CompactionEngine};
use north_conversations::{ConversationId, ItemId, SegmentId};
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

fn defer_config() -> R<CompactionConfig> {
    Ok(CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"background\"\nkeep_recent_messages = 2\n\
         [compaction.background]\nprepare_at = 0.70\napply_at = 0.90\nfallback = \"defer\"\n\
         [compaction.limits]\nmax_concurrent_preparations = 1\nmax_preparations_per_conversation = 1\n\
         max_retained_candidates = 1\nmax_attempts = 1\nretry_cooldown_ms = 60000\n",
    )?)
}

async fn wait_idle(engine: &CompactionEngine) {
    for _ in 0..50 {
        if engine.status().active_preparations == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn c9_w18_w21_w22_w23_fallback_cancel_shutdown_and_limits() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = defer_config()?;
    assert_eq!(cfg.fallback, BackgroundFallback::Defer);
    let b = support::binding("default", Some(1150), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let gate = Arc::new(Notify::new());
    let inference = support::FakeInference::gated("never ready", Arc::clone(&gate));
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inference.clone());

    let conv1 = ConversationId::generate();
    let conv2 = ConversationId::generate();
    let (msgs, ids) = history_messages(6, 80);
    let r1 = support::make_request(
        conv1,
        SegmentId::root(conv1),
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(750), None)),
    );
    assert!(engine.evaluate_boundary(r1).await?.is_none());
    tokio::time::timeout(Duration::from_secs(2), inference.entered.notified()).await?;

    // C9-W23: global concurrency cap of 1 blocks conv2 from starting a second prep.
    let r2 = support::make_request(
        conv2,
        SegmentId::root(conv2),
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(750), None)),
    );
    assert!(engine.evaluate_boundary(r2).await?.is_none());
    assert_eq!(inference.calls.load(Ordering::SeqCst), 1);

    // C9-W18: fallback=defer when apply_at hit before bg prep completes.
    let r1_92 = support::make_request(
        conv1,
        SegmentId::root(conv1),
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(920), None)),
    );
    assert!(engine.evaluate_boundary(r1_92).await?.is_none());
    assert_eq!(engine.status().fallbacks_executed, 1);

    // C9-W21: cancelling preparation does NOT fail main run and does NOT poison failure cooldown.
    assert!(engine.cancel_preparation(conv1));
    wait_idle(&engine).await;
    assert_eq!(engine.status().failures, 0);

    // C9-W22: shutdown closes admissions and completes cleanly even with active prep.
    let r_shut = support::make_request(
        conv2,
        SegmentId::root(conv2),
        b,
        msgs,
        ids,
        Some(support::usage(Some(750), None)),
    );
    assert!(engine.evaluate_boundary(r_shut).await?.is_none());
    tokio::time::timeout(Duration::from_secs(2), inference.entered.notified()).await?;
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_w19_w27_inference_failure_enters_cooldown_and_boundary_errors() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let mut cfg = defer_config()?;
    let b = support::binding("default", Some(1150), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let conv1 = ConversationId::generate();
    let (msgs, ids) = history_messages(6, 80);
    let r1 = support::make_request(
        conv1,
        SegmentId::root(conv1),
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(750), None)),
    );

    let failing = support::FakeInference::failing("provider down");
    let eng_cd = CompactionEngine::new(
        cfg.clone(),
        support::origin()?,
        store.clone(),
        catalog.clone(),
        failing.clone(),
    );
    assert!(eng_cd.evaluate_boundary(r1.clone()).await?.is_none());
    wait_idle(&eng_cd).await;
    assert_eq!(eng_cd.status().failures, 1);
    assert!(eng_cd.evaluate_boundary(r1).await?.is_none());
    assert_eq!(failing.calls.load(Ordering::SeqCst), 1);
    eng_cd.shutdown().await;

    cfg.strategy = north_compaction::StrategyMode::Boundary;
    let failing2 = support::FakeInference::failing("provider down");
    let eng2 = CompactionEngine::new(cfg, support::origin()?, store, catalog, failing2);
    let r_fail = support::make_request(
        conv1,
        SegmentId::root(conv1),
        b,
        msgs,
        ids,
        Some(support::usage(Some(950), None)),
    );
    assert!(eng2.evaluate_boundary(r_fail).await.is_err());
    assert_eq!(eng2.status().failures, 1);
    eng2.shutdown().await;
    Ok(())
}
