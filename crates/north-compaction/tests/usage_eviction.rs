//! Accounting and background-eviction witnesses (`H41`, `C9-A07`): verifies
//! that when the bounded per-conversation `unaccounted_usage` map evicts older
//! conversations, their billable usage is preserved on
//! `CompactionStatus::evicted_unaccounted_usage` rather than silently dropped.

mod support;

use norte_core::Message;
use north_compaction::{CompactionConfig, CompactionEngine};
use north_conversations::{ConversationId, ItemId, SegmentId};
use std::sync::Arc;
use support::R;

#[tokio::test]
async fn h41_evicted_unaccounted_usage_remains_observable_on_status() -> R {
    let ts = support::open_store().await?;
    let store = ts.store;
    // Boundary strategy + oversized summary deterministically fails reduction
    // synchronously on every conversation, recording 10 input tokens into
    // `unaccounted_usage` and evicting 8 entries past MAX_META_ENTRIES = 512.
    let cfg = CompactionConfig::from_toml(
        "[compaction]\nstrategy = \"boundary\"\nkeep_recent_messages = 2\n\
         [compaction.boundary]\ntrigger_at = 0.50\n\
         [compaction.budget]\nconservative_bytes_per_token = 1\nmax_summary_ratio_bps = 100\n",
    )?;
    let b = support::binding("default", Some(1000), Some(100))?;
    let catalog = Arc::new(support::FakeCatalog {
        bindings: vec![b.clone()],
    });
    let inf = support::FakeInference::summary(&"S".repeat(500), 10, 2);
    let engine = CompactionEngine::new(cfg, support::origin()?, store, catalog, inf);

    let msgs = vec![
        Message::user("a".repeat(200)),
        Message::assistant("b".repeat(200)),
        Message::user("c".repeat(200)),
        Message::assistant("d".repeat(200)),
    ];
    let ids: Vec<ItemId> = (0..msgs.len()).map(|_| ItemId::generate()).collect();

    for _ in 0..520 {
        let conv = ConversationId::generate();
        let req = support::make_request(
            conv,
            SegmentId::root(conv),
            b.clone(),
            msgs.clone(),
            ids.clone(),
            Some(support::usage(Some(800), None)),
        );
        assert!(engine.evaluate_boundary(req).await.is_err());
    }
    engine.shutdown().await;
    let st = engine.status();
    assert_eq!(st.compaction_usage.input_tokens, Some(5_200));
    assert_eq!(st.pending_unaccounted_usage.input_tokens, Some(5_120));
    assert_eq!(st.evicted_unaccounted_usage.input_tokens, Some(80));
    assert_eq!(
        st.pending_unaccounted_usage.input_tokens.unwrap_or(0)
            + st.evicted_unaccounted_usage.input_tokens.unwrap_or(0),
        st.compaction_usage.input_tokens.unwrap_or(0)
    );
    Ok(())
}
