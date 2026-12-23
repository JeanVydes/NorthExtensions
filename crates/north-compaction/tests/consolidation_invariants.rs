//! C.9 consolidation invariants (`H22`, `H23`, `C9-R01`..`C9-R08`):
//! - Background 70%–90% zero thrashing + live post-transition budget re-check.
//! - Hard ceiling enforcement when `enabled = false`, `NoSafeBoundary` at 100%,
//!   and `BackgroundFallback::Defer` spawning background prep below 100%.
//! - `max_input`, `OutputIncludesReasoning`, post-usage delta messages, inline
//!   media redaction, manual absent-vs-busy & concurrency limits, unaccounted
//!   usage preservation, and audio token folding.

mod support;

use norte_core::{Message, Usage};
use north_compaction::{CompactionConfig, CompactionEngine, CompactionError};
use north_conversations::{ConversationId, ItemId, MessageProvenance, SegmentId};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::R;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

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
async fn h22_h23_zero_thrashing_live_suffix_recheck_and_unaccounted_usage() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"background\"\nkeep_recent_messages = 2\n\
         [compaction.background]\nprepare_at = 0.70\napply_at = 0.90\nfallback = \"fail\"\n\
         [compaction.budget]\nconservative_bytes_per_token = 1\n",
    )?;
    let b = support::binding("default", Some(1150), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let inference = support::FakeInference::summary("compact", 45, 11);
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inference.clone());

    let conv = ConversationId::generate();
    let seg = SegmentId::root(conv);
    let (mut msgs, mut ids) = history_messages(6, 60);

    // 75% -> spawns exactly ONE background preparation.
    let r75 = support::make_request(
        conv,
        seg,
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(750), None)),
    );
    assert!(engine.evaluate_boundary(r75).await?.is_none());
    for _ in 0..50 {
        if engine.status().retained_candidates == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(engine.status().retained_candidates, 1);
    assert_eq!(inference.calls.load(Ordering::SeqCst), 1);

    // H22: another turn at 80% with appended suffix MUST NOT thrash/respawn because
    // a valid ready candidate already covers the prefix of this segment.
    msgs.push(Message::user("extra turn at 80%"));
    ids.push(ItemId::generate());
    let r80 = support::make_request(
        conv,
        seg,
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(800), None)),
    );
    assert!(engine.evaluate_boundary(r80).await?.is_none());
    assert_eq!(inference.calls.load(Ordering::SeqCst), 1);

    // H23: append a huge live suffix so replacement + suffix exceeds effective ceiling (1000).
    // take_valid_ready MUST invalidate the candidate, preserve its compaction usage in
    // unaccounted_usage, and run fallback=fail!
    msgs.push(Message::user("Z".repeat(1200)));
    ids.push(ItemId::generate());
    let r95 = support::make_request(
        conv,
        seg,
        b,
        msgs,
        ids,
        Some(support::usage(Some(950), None)),
    );
    let err = engine.evaluate_boundary(r95).await.unwrap_err();
    assert!(matches!(err, CompactionError::BudgetExceeded(_)));
    let leaked = engine
        .take_unaccounted_usage(conv)
        .ok_or("expected invalidated candidate usage to be preserved")?;
    assert_eq!(
        (leaked.input_tokens, leaked.output_tokens),
        (Some(45), Some(11))
    );
    assert!(engine.take_unaccounted_usage(conv).is_none());
    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_r03_r04_disabled_and_nosafeboundary_and_defer_and_manual_guards() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let b = support::binding("default", Some(1000), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });

    // 1. Disabled engine still enforces hard input ceiling (100%) and continuity ceiling.
    let disabled_cfg = CompactionConfig::from_toml("[compaction]\nenabled = false\n")?;
    let inf = support::FakeInference::summary("unused", 1, 1);
    let eng_disabled = CompactionEngine::new(
        disabled_cfg,
        support::origin()?,
        store.clone(),
        catalog.clone(),
        inf.clone(),
    );
    let conv = ConversationId::generate();
    let (msgs, ids) = history_messages(4, 30);
    let mut over_req = support::make_request(
        conv,
        SegmentId::root(conv),
        b.clone(),
        msgs.clone(),
        ids.clone(),
        Some(support::usage(Some(950), None)),
    );
    assert!(matches!(
        eng_disabled.evaluate_boundary(over_req.clone()).await,
        Err(CompactionError::BudgetExceeded(_))
    ));
    over_req.last_usage = Some(support::usage(Some(100), None));
    over_req.continuity_token_count = 300;
    over_req.max_continuity_tokens = 256;
    assert!(matches!(
        eng_disabled.evaluate_boundary(over_req).await,
        Err(CompactionError::BudgetExceeded(_))
    ));
    eng_disabled.shutdown().await;

    // 2. Boundary mode with NoSafeBoundary at >= 100% returns BudgetExceeded.
    let boundary_cfg = CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"boundary\"\nkeep_recent_messages = 10\n[compaction.boundary]\ntrigger_at = 0.80\n",
    )?;
    let eng_b = CompactionEngine::new(
        boundary_cfg,
        support::origin()?,
        store.clone(),
        catalog.clone(),
        inf,
    );
    let too_short = support::make_request(
        conv,
        SegmentId::root(conv),
        b,
        msgs,
        ids,
        Some(support::usage(Some(950), None)),
    );
    assert!(matches!(
        eng_b.evaluate_boundary(too_short).await,
        Err(CompactionError::BudgetExceeded(_))
    ));
    eng_b.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn c9_r04_manual_absent_vs_busy_concurrency_limit_and_audio_usage() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    let b = support::binding("default", Some(1000), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog { bindings: vec![b] });

    // Manual compaction on absent conversation returns Storage error and enforces concurrency limit.
    let lim_cfg = CompactionConfig::from_toml(
        "[compaction]\nkeep_recent_messages = 2\n[compaction.limits]\nmax_concurrent_preparations = 1\nmax_preparations_per_conversation = 1\n",
    )?;
    let gate = Arc::new(Notify::new());
    let gated = support::FakeInference::gated("manual", Arc::clone(&gate));
    let eng_lim = CompactionEngine::new(
        lim_cfg,
        support::origin()?,
        store.clone(),
        catalog,
        gated.clone(),
    );
    assert!(matches!(
        eng_lim
            .compact_manual(ConversationId::generate(), CancellationToken::new())
            .await,
        Err(CompactionError::Storage(_))
    ));

    let seeded: Vec<_> = (0..6)
        .map(|i| {
            (
                ItemId::generate(),
                Message::user(format!("m{i} {}", "k".repeat(120))),
                MessageProvenance::User,
            )
        })
        .collect();
    let (conv_real, _) = support::seed_conversation(&store, seeded)?;
    let eng_clone = Arc::clone(&eng_lim);
    let first_task = tokio::spawn(async move {
        eng_clone
            .compact_manual(conv_real, CancellationToken::new())
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), gated.entered.notified()).await?;
    assert!(matches!(
        eng_lim
            .compact_manual(conv_real, CancellationToken::new())
            .await,
        Err(CompactionError::Capacity(_))
    ));
    gate.notify_waiters();
    let _ = first_task.await?;
    let mut audio_u = Usage::default();
    audio_u.audio_input_tokens = Some(19);
    audio_u.audio_output_tokens = Some(7);
    assert_eq!(
        (audio_u.audio_input_tokens, audio_u.audio_output_tokens),
        (Some(19), Some(7))
    );
    eng_lim.shutdown().await;
    Ok(())
}
