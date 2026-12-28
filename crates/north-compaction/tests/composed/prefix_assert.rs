//! Real HTTP wire-boundary raw-byte prefix stability and post-restart
//! verification (`H07`, `H08`, `H11`, `H12`, `H14`, `H18`, `H24`, `H35`).
#![expect(
    clippy::disallowed_types,
    reason = "H35 compares the complete raw JSON HTTP request envelope without dropping fields"
)]

use super::support::R;
use north_conversations::{
    ConversationId, ConversationStore, MessageProvenance, PageLimit, ReadRequest, Wait,
};
use north_conversations_jsonl::{StorageBackend, StorageConfig, storage::jsonl::JsonlStore};
use north_extension_api::ExtensionId;
use north_extension_host::InstanceRoot;
use serde::Deserialize;
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

#[derive(Debug, Deserialize)]
struct CapturedRecord {
    #[allow(dead_code, reason = "captured for HTTP route verification")]
    path: String,
    raw_body_hex: String,
}

fn decode_hex(hex: &str) -> R<Vec<u8>> {
    let bytes = hex.as_bytes();
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err("odd hex length".into());
    }
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let s = std::str::from_utf8(pair)?;
        out.push(u8::from_str_radix(s, 16)?);
    }
    Ok(out)
}

#[derive(Debug)]
pub(super) struct ProviderRequest {
    raw_body: Vec<u8>,
    body: serde_json::Value,
}

impl ProviderRequest {
    pub(super) fn from_log_line(line: &str) -> R<Self> {
        let rec: CapturedRecord = serde_json::from_str(line)?;
        let raw_body = decode_hex(&rec.raw_body_hex)?;
        let body: serde_json::Value = serde_json::from_slice(&raw_body)?;
        Ok(Self { raw_body, body })
    }

    fn model(&self) -> Option<&str> {
        self.body.get("model").and_then(serde_json::Value::as_str)
    }

    fn prompt_cache_key(&self) -> Option<&str> {
        self.body
            .get("prompt_cache_key")
            .and_then(serde_json::Value::as_str)
    }

    fn tools(&self) -> Option<&serde_json::Value> {
        self.body.get("tools")
    }

    fn messages(&self) -> R<&[serde_json::Value]> {
        self.body
            .get("messages")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| "missing messages array in raw HTTP body".into())
    }

    /// Extracts the raw transmitted UTF-8 slice for the leading `count`
    /// elements of the `"messages":[...]` array directly from `self.raw_body`.
    fn raw_messages_prefix(&self, count: usize) -> R<&[u8]> {
        let marker = b"\"messages\":[";
        let start = self
            .raw_body
            .windows(marker.len())
            .position(|w| w == marker)
            .ok_or("messages marker not found in raw HTTP body")?
            .saturating_add(marker.len());
        let slice = self.raw_body.get(start..).ok_or("messages start OOB")?;
        let (mut depth, mut in_str, mut esc, mut seen) = (0_usize, false, false, 0_usize);
        for (idx, &byte) in slice.iter().enumerate() {
            if in_str {
                if esc {
                    esc = false;
                } else if byte == b'\\' {
                    esc = true;
                } else if byte == b'"' {
                    in_str = false;
                }
                continue;
            }
            match byte {
                b'"' => in_str = true,
                b'{' | b'[' => depth = depth.saturating_add(1),
                b'}' | b']' => {
                    if depth == 0 {
                        return Err("unexpected end of messages array".into());
                    }
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        seen = seen.saturating_add(1);
                        if seen == count {
                            return slice
                                .get(..idx.saturating_add(1))
                                .ok_or_else(|| "prefix slice OOB".into());
                        }
                    }
                }
                _ => {}
            }
        }
        Err("fewer messages than expected in raw HTTP body".into())
    }
}

fn msg_contains_text(msg: &serde_json::Value, needle: &str) -> bool {
    match msg.get("content") {
        Some(serde_json::Value::String(s)) => s.contains(needle),
        Some(serde_json::Value::Array(parts)) => parts.iter().any(|p| {
            p.get("text")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|t| t.contains(needle))
        }),
        _ => false,
    }
}

fn is_compaction_req(req: &ProviderRequest) -> bool {
    req.messages().is_ok_and(|msgs| {
        msgs.iter().any(|m| {
            m.get("role").and_then(serde_json::Value::as_str) == Some("system")
                && msg_contains_text(m, "<conversation_history>")
        })
    })
}

/// Verifies exact raw HTTP body bytes, complete JSON envelope equality
/// (`model`, `tools`, `prompt_cache_key`, every field of every message),
/// reconnect invariance, real daemon restart invariance, and post-compaction
/// prefix stability on requests captured verbatim by `witness.py` (`H35`).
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
    for creq in &compaction_reqs {
        assert_ne!(creq.prompt_cache_key(), Some(expected_key.as_str()));
    }

    let main_reqs: Vec<&ProviderRequest> = reqs.iter().filter(|r| !is_compaction_req(r)).collect();
    assert!(
        main_reqs.len() >= 6,
        "expected >=6 main HTTP requests across turns, reconnect, and restart, got {}",
        main_reqs.len()
    );

    let ref_tools = main_reqs.first().ok_or("missing first req")?.tools();
    for req in &main_reqs {
        assert_eq!(req.model(), Some("fixture-chat"));
        assert_eq!(req.prompt_cache_key(), Some(expected_key.as_str()));
        assert_eq!(
            req.tools(),
            ref_tools,
            "tools envelope drifted across turns"
        );
    }

    let mut verified_prefix_transitions = 0_usize;
    let mut prev_main: Option<&ProviderRequest> = None;
    for req in reqs {
        if is_compaction_req(req) {
            prev_main = None;
            continue;
        }
        if let Some(prev) = prev_main {
            let prev_msgs = prev.messages()?;
            let next_msgs = req.messages()?;
            let prefix = next_msgs
                .get(..prev_msgs.len())
                .ok_or("missing prefix slice across non-compacted turns")?;
            assert_eq!(prev_msgs, prefix, "HTTP JSON message prefix diverged");
            assert_eq!(
                prev.raw_messages_prefix(prev_msgs.len())?,
                req.raw_messages_prefix(prev_msgs.len())?,
                "raw transmitted HTTP body bytes diverged across consecutive turns"
            );
            verified_prefix_transitions = verified_prefix_transitions.saturating_add(1);
        }
        prev_main = Some(req);
    }
    assert!(
        verified_prefix_transitions >= 2,
        "expected >=2 verified raw-byte prefix steps, got {verified_prefix_transitions}"
    );

    let before = main_reqs
        .get(main_reqs.len().saturating_sub(2))
        .ok_or("missing pre-restart request")?;
    let after = main_reqs.last().ok_or("missing post-restart request")?;
    let before_msgs = before.messages()?;
    let after_msgs = after.messages()?;
    assert!(
        after_msgs
            .iter()
            .any(|m| msg_contains_text(m, "Compact summary:")),
        "post-restart turn did not carry compacted summary"
    );
    assert!(after_msgs.len() > before_msgs.len());
    assert_eq!(
        before.raw_messages_prefix(before_msgs.len())?,
        after.raw_messages_prefix(before_msgs.len())?,
        "raw HTTP body bytes mutated across real northd restart"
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
        MessageProvenance::Extension {
            extension: ExtensionId::new("north.compaction")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    Ok(())
}
