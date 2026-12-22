//! Deterministic tests for strict TOML configuration (C9-W26) and effective
//! context budget modeling including model switches (C9-W17).

mod support;

use norte_core::{MediaPart, MediaSource, Message, Part, Role};
use north_agent_loop::BudgetMeasurement;
use north_compaction::{CompactionConfig, StrategyMode, evaluate_budget, reached, threshold_bps};
use north_conversations::{ConversationId, ItemId, SegmentId};

use support::R;

#[test]
fn c9_w26_rejects_invalid_and_unknown_config() -> R {
    assert!(CompactionConfig::from_toml("").is_ok());
    assert!(
        CompactionConfig::from_toml(
            "[compaction]\nenabled = true\nstrategy = \"background\"\n\
             [compaction.background]\nprepare_at = 0.70\napply_at = 0.90\nfallback = \"boundary\"\n\
             [compaction.limits]\nmax_concurrent_preparations = 2\nmax_preparations_per_conversation = 1\n"
        )
        .is_ok()
    );
    // Unknown field rejected.
    assert!(CompactionConfig::from_toml("[compaction]\nbogus = true\n").is_err());
    // Inverted thresholds rejected.
    assert!(
        CompactionConfig::from_toml(
            "[compaction.background]\nprepare_at = 0.90\napply_at = 0.70\n"
        )
        .is_err()
    );
    // Insufficient headroom rejected.
    assert!(
        CompactionConfig::from_toml(
            "[compaction.background]\nprepare_at = 0.88\napply_at = 0.90\n"
        )
        .is_err()
    );
    // NaN / Inf / out-of-range rejected.
    assert!(CompactionConfig::from_toml("[compaction.boundary]\ntrigger_at = nan\n").is_err());
    assert!(CompactionConfig::from_toml("[compaction.boundary]\ntrigger_at = inf\n").is_err());
    assert!(CompactionConfig::from_toml("[compaction.boundary]\ntrigger_at = 1.5\n").is_err());
    assert!(CompactionConfig::from_toml("[compaction.boundary]\ntrigger_at = 0.0\n").is_err());
    // Exact 0.05 headroom with IEEE 754 floats (0.95 - 0.90 = 0.04999999999999993) succeeds.
    assert!(
        CompactionConfig::from_toml(
            "[compaction.background]\nprepare_at = 0.90\napply_at = 0.95\n"
        )
        .is_ok()
    );
    // Dangling symlink config.toml is rejected (never silently falls back to defaults).
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("missing.toml");
        std::os::unix::fs::symlink(&target, dir.path().join("config.toml"))?;
        assert!(CompactionConfig::load_dir(dir.path()).is_err());
    }
    // Fail-closed authority defaults: only north.agent-loop, no global status, no manual all.
    let def = CompactionConfig::default();
    assert!(
        def.authority
            .allows_consumer(&north_extension_api::ExtensionId::new("north.agent-loop")?)
    );
    assert!(
        !def.authority
            .allows_consumer(&north_extension_api::ExtensionId::new("example.other")?)
    );
    assert!(!def.authority.allow_global_status);
    assert!(
        !def.authority
            .allows_conversation(ConversationId::generate())
    );
    // Per-conversation exceeding global rejected.
    assert!(
        CompactionConfig::from_toml(
            "[compaction.limits]\nmax_concurrent_preparations = 1\nmax_preparations_per_conversation = 2\n"
        )
        .is_err()
    );
    // Zero timeout / empty model binding / zero bytes-per-token rejected.
    assert!(
        CompactionConfig::from_toml("[compaction.limits]\npreparation_timeout_ms = 0\n").is_err()
    );
    assert!(CompactionConfig::from_toml("[compaction]\nmodel_binding = \"  \"\n").is_err());
    assert!(
        CompactionConfig::from_toml("[compaction.budget]\nconservative_bytes_per_token = 0\n")
            .is_err()
    );
    // Boundary strategy parses cleanly.
    let bd = CompactionConfig::from_toml("[compaction]\nstrategy = \"boundary\"\n")?;
    assert_eq!(bd.strategy, StrategyMode::Boundary);
    Ok(())
}

#[test]
fn c9_w17_budget_accounts_for_reserves_multimodal_observed_unknown_and_model_switch() -> R {
    let cfg = CompactionConfig::default();
    let conv = ConversationId::generate();
    let seg = SegmentId::root(conv);
    let msgs = vec![
        Message::user("hello world ".repeat(40)),
        Message::new(
            Role::User,
            vec![Part::Media(MediaPart {
                kind: norte_core::MediaKind::Image,
                mime: norte_core::MimeType::new("image/png")?,
                source: MediaSource::Url("https://example.invalid/a.png".into()),
                metadata: norte_core::MediaMetadata::default(),
            })],
        ),
    ];
    let ids = vec![ItemId::generate(), ItemId::generate()];

    // Conservative estimate includes instructions, tools, text, multimodal,
    // output reserve, and reasoning reserve.
    let large_model = support::binding("big", Some(4000), Some(200))?;
    let req = support::make_request(conv, seg, large_model, msgs.clone(), ids.clone(), None);
    let snap = evaluate_budget(&cfg, &req);
    assert_eq!(snap.measurement, BudgetMeasurement::ConservativeEstimate);
    assert_eq!(snap.effective_input_budget, Some(4000 - 100 - 50));
    assert!(snap.current_input_tokens >= 1024);

    // Observed usage takes precedence when larger than conservative estimate.
    let observed = support::usage(Some(3000), Some(200));
    let req_obs = support::make_request(
        conv,
        seg,
        support::binding("big", Some(4000), Some(200))?,
        msgs.clone(),
        ids.clone(),
        Some(observed.clone()),
    );
    let snap_obs = evaluate_budget(&cfg, &req_obs);
    assert_eq!(snap_obs.measurement, BudgetMeasurement::Observed);
    assert_eq!(snap_obs.current_input_tokens, 3200);
    assert!(reached(&snap_obs, threshold_bps(0.70)));

    // Model switch to smaller window raises utilization immediately.
    let req_small = support::make_request(
        conv,
        seg,
        support::binding("small", Some(2000), Some(100))?,
        msgs.clone(),
        ids.clone(),
        Some(observed),
    );
    let snap_small = evaluate_budget(&cfg, &req_small);
    assert_eq!(snap_small.effective_input_budget, Some(1850));
    assert_eq!(snap_small.utilization_bps, Some(10_000));

    // Unknown capacity is explicitly surfaced (never faked as exact).
    let req_unk = support::make_request(
        conv,
        seg,
        support::binding("unknown", None, None)?,
        msgs,
        ids,
        None,
    );
    let snap_unk = evaluate_budget(&cfg, &req_unk);
    assert_eq!(snap_unk.measurement, BudgetMeasurement::UnknownCapacity);
    assert_eq!(snap_unk.effective_input_budget, None);
    assert_eq!(snap_unk.utilization_bps, None);
    Ok(())
}
