//! Real HTTP wire-boundary prefix stability, request types, and post-restart
//! verification (`H07`, `H08`, `H11`, `H12`, `H14`, `H18`, `H24`).

use super::support::R;
use north_conversations::{
    ConversationId, ConversationStore, MessageProvenance, PageLimit, ReadRequest, StorageBackend,
    StorageConfig, Wait, storage::jsonl::JsonlStore,
};
use north_extension_api::ExtensionId;
use north_extension_host::InstanceRoot;
use serde::Deserialize;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

#[derive(Debug, Deserialize)]
pub(super) struct ProviderRequest {
    #[serde(default)]
    pub(super) model: String,
    #[serde(default)]
    pub(super) prompt_cache_key: Option<String>,
    pub(super) messages: Vec<ProviderMessage>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub(super) struct ProviderMessage {
    pub(super) role: String,
    #[serde(default)]
    pub(super) content: Option<ProviderContent>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(super) enum ProviderContent {
    Text(String),
    Parts(Vec<ProviderContentPart>),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub(super) struct ProviderContentPart {
    #[serde(default)]
    pub(super) text: Option<String>,
}

impl ProviderMessage {
    pub(super) fn contains_text(&self, needle: &str) -> bool {
        match self.content.as_ref() {
            Some(ProviderContent::Text(s)) => s.contains(needle),
            Some(ProviderContent::Parts(parts)) => parts
                .iter()
                .any(|p| p.text.as_deref().is_some_and(|t| t.contains(needle))),
            None => false,
        }
    }
}

fn is_compaction_req(req: &ProviderRequest) -> bool {
    req.messages
        .iter()
        .any(|m| m.role == "system" && m.contains_text("<conversation_history>"))
}

/// Verifies exact serialized HTTP JSON prefix stability, stable
/// `prompt_cache_key`, reconnect invariance, real daemon restart invariance,
/// and post-compaction prefix stability on requests captured by `witness.py`.
pub(super) fn verify_http_prefix_stability(
    reqs: &[ProviderRequest],
    conv_auth: ConversationId,
) -> R {
    let expected_key = format!("north:conv:{conv_auth}");
    let compaction_reqs: Vec<&ProviderRequest> =
        reqs.iter().filter(|r| is_compaction_req(r)).collect();
    assert!(
        !compaction_reqs.is_empty(),
        "expected at least one real compaction inference request"
    );
    // Compaction requests must not impersonate the main conversation cache key.
    for creq in &compaction_reqs {
        assert_ne!(
            creq.prompt_cache_key.as_deref(),
            Some(expected_key.as_str())
        );
    }

    let main_reqs: Vec<&ProviderRequest> = reqs.iter().filter(|r| !is_compaction_req(r)).collect();
    assert!(
        main_reqs.len() >= 6,
        "expected >=6 main HTTP requests across turns, reconnect, and restart, got {}",
        main_reqs.len()
    );

    // H14: every main HTTP POST sent by northd + norte-openai carries exact stable prompt_cache_key.
    for req in &main_reqs {
        assert_eq!(req.model, "fixture-chat");
        assert_eq!(
            req.prompt_cache_key.as_deref(),
            Some(expected_key.as_str()),
            "expected prompt_cache_key {expected_key:?} on main HTTP request"
        );
    }

    // H07/H08/H11/H12/H18/H24: between any two consecutive main HTTP requests
    // that have no intervening compaction request, the prior request's entire
    // serialized messages array MUST be an exact prefix of the next request!
    let mut verified_prefix_transitions = 0_usize;
    let mut prev_main: Option<&ProviderRequest> = None;
    for req in reqs {
        if is_compaction_req(req) {
            prev_main = None;
            continue;
        }
        if let Some(prev) = prev_main {
            let prefix = req
                .messages
                .get(..prev.messages.len())
                .ok_or("missing prefix slice across non-compacted turns")?;
            assert_eq!(
                prev.messages.as_slice(),
                prefix,
                "HTTP wire prefix diverged between consecutive turns without compaction"
            );
            verified_prefix_transitions = verified_prefix_transitions.saturating_add(1);
        }
        prev_main = Some(req);
    }
    assert!(
        verified_prefix_transitions >= 2,
        "expected >=2 verified same-segment append-only prefix steps (including reconnect and daemon restart), got {verified_prefix_transitions}"
    );

    // H12/H18/H24: specifically verify the last two requests (before & after real northd restart)
    // preserved the exact post-compaction summary prefix byte-for-byte!
    let before_restart = main_reqs
        .get(main_reqs.len().saturating_sub(2))
        .ok_or("missing pre-restart request")?;
    let after_restart = main_reqs.last().ok_or("missing post-restart request")?;
    assert!(
        after_restart
            .messages
            .iter()
            .any(|m| m.contains_text("Compact summary:")),
        "post-restart turn did not carry compacted summary"
    );
    assert!(
        after_restart.messages.len() > before_restart.messages.len(),
        "post-restart turn should append to prior post-compaction segment"
    );
    let post_prefix = after_restart
        .messages
        .get(..before_restart.messages.len())
        .ok_or("missing post-restart prefix")?;
    assert_eq!(
        before_restart.messages.as_slice(),
        post_prefix,
        "HTTP prefix mutated across real northd restart"
    );
    Ok(())
}

pub(super) fn verify_persisted_compaction_provenance(
    instance: &InstanceRoot,
    conv_auth: ConversationId,
) -> R {
    let store = JsonlStore::open(
        &instance.extension_dir(&ExtensionId::new("north.conversations")?),
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
        },
    )?;
    let wait = Wait::new(Duration::from_secs(5));
    let head = store.head(conv_auth, &wait)?.ok_or("head missing")?;
    let page = store.read(
        ReadRequest {
            snapshot: head,
            after: None,
            limit: PageLimit::new(32)?,
        },
        &wait,
    )?;
    let first = page.entries.first().ok_or("empty compacted segment")?;
    assert_eq!(
        first.provenance,
        MessageProvenance::Extension(ExtensionId::new("north.compaction")?)
    );
    Ok(())
}
