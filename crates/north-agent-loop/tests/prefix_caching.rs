//! Deterministic prefix caching, `CacheClass` partitioning, `cache_key`,
//! `cache_boundaries`, retry invariance, and negative mutation witnesses
//! (`H07`..`H10`, `H13`..`H16`, `CACHE-R01`, `CACHE-R02`).
#![cfg(feature = "native")]

mod support;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, submit_req};
use norte_core::{
    CacheClass, CacheMechanism, CallId, Feature, GenerationCapabilities, Modality, Part,
    ProviderError, ProviderErrorKind, Role, ToolKind,
};
use north_agent_loop::InputId;
use north_agents::Instructions;
use north_conversations::{
    ConversationId, CreateConversation, ItemId, MessageEvidence, MessageProvenance, NewMessage,
    OperationId, ToolDisclosures, Wait,
};
use north_inference_api::{ContinuityProof, InferenceError};
use std::time::Duration;
use support::{R, inference, models};
use tokio_util::sync::CancellationToken;

fn caps(explicit_cache: bool, max_bp: Option<u8>, cache_key: bool) -> R<GenerationCapabilities> {
    let mut b = GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .tool_kind(ToolKind::Function);
    if explicit_cache {
        b = b.cache_mechanism(CacheMechanism::Explicit);
    }
    if let Some(bp) = max_bp {
        b = b.max_cache_breakpoints(bp);
    }
    if cache_key {
        b = b.feature(Feature::PromptCacheKey);
    }
    Ok(b.build()?)
}

fn catalog_with(c: GenerationCapabilities) -> R<models::Catalog> {
    let mut cat = models::Catalog::new();
    cat.add_with_capabilities("primary", "acme/edge", "family/model-a", c)?;
    cat.with_default("primary")
}

#[tokio::test]
async fn h07_h08_h09_h10_h14_h15_prefix_boundaries_cache_key_and_retry_invariance() -> R {
    let call_id = CallId::new();
    let h = Harness::start_custom(
        vec![
            inference::Response::Native(
                vec![Part::ToolCall(norte_core::ToolCallPart {
                    call_id,
                    name: "echo".parse()?,
                    arguments: serde_json::from_str("{\"text\":\"ping\"}")?,
                    continuity: None,
                })],
                norte_core::FinishReason::ToolCalls,
            ),
            inference::Response::Error(InferenceError::execution(norte_core::Error::provider(
                ProviderError::new(ProviderErrorKind::RateLimited, "rate limited"),
            ))),
            inference::Response::Text("tool done".into()),
            inference::Response::Text("second turn done".into()),
        ],
        true,
        None,
        Some(catalog_with(caps(true, Some(2), true)?)?),
        None,
        None,
    )
    .await?;

    let conv = h.create_conv(vec![])?;
    let out1 = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "turn 1"),
            CancellationToken::new(),
        )
        .await?;
    let out2 = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "turn 2"),
            CancellationToken::new(),
        )
        .await?;

    let reqs = h.inference.requests()?;
    assert_eq!(reqs.len(), 4);
    let expected_key = format!("north:conv:{conv}");

    // H14: stable neutral cache_key across all requests and turns.
    for req in &reqs {
        assert_eq!(
            req.cache_key.as_ref().map(norte_core::CacheKey::as_str),
            Some(expected_key.as_str())
        );
        // H15: explicit cache_boundaries emitted and capped at 2.
        assert!(!req.cache_boundaries.is_empty() && req.cache_boundaries.len() <= 2);
        assert_eq!(req.cache_boundaries.first().copied(), Some(1));
    }

    // H10: retry request (index 2) is byte-for-byte identical to failed attempt (index 1).
    assert_eq!(
        serde_json::to_vec(&reqs[1].messages)?,
        serde_json::to_vec(&reqs[2].messages)?
    );
    assert_eq!(reqs[1].cache_boundaries, reqs[2].cache_boundaries);
    assert_eq!(reqs[1].tools, reqs[2].tools);

    // H08/H09: append-only prefix equality across turns and tool round-trip.
    assert_eq!(reqs[0].messages, reqs[1].messages[..reqs[0].messages.len()]);
    assert_eq!(reqs[2].messages, reqs[3].messages[..reqs[2].messages.len()]);

    // Stable prompt-free prefix_digest is identical across all completed turns on same config.
    let d1 = out1.usage.attempts[0]
        .prefix_digest
        .ok_or("missing digest 1")?;
    let d2 = out2.usage.attempts[0]
        .prefix_digest
        .ok_or("missing digest 2")?;
    assert_ne!(d1.as_bytes(), &[0_u8; 32]);
    assert_eq!(d1, d2);

    h.stop().await
}

#[tokio::test]
async fn h14_h15_cache_class_partition_remaps_continuity_and_respects_capability_gates() -> R {
    // 1. Capabilities WITH Explicit cache + PromptCacheKey: test Critical/Ephemeral partition
    //    and MessageProof.index remapping!
    let h = Harness::start_custom(
        vec![inference::Response::Text("ok".into())],
        false,
        None,
        Some(catalog_with(caps(true, Some(2), true)?)?),
        None,
        None,
    )
    .await?;

    let conv = ConversationId::generate();
    let wait = Wait::new(Duration::from_secs(5));
    let mut eph_msg = norte_core::Message::user("ephemeral hint");
    eph_msg.cache = CacheClass::Ephemeral;
    let crit_msg = norte_core::Message::assistant("critical assistant");
    let eph_proof = serde_json::from_slice::<ContinuityProof>(&serde_json::to_vec(&[1_u8; 32])?)?;
    let crit_proof = serde_json::from_slice::<ContinuityProof>(&serde_json::to_vec(&[2_u8; 32])?)?;
    h.store().create(
        CreateConversation {
            id: conv,
            operation_id: OperationId::generate(),
            name: north_conversations::ConversationName::new("partition")?,
            messages: vec![
                NewMessage {
                    id: ItemId::generate(),
                    message: eph_msg,
                    provenance: MessageProvenance::User,
                    evidence: MessageEvidence {
                        continuity: Some(eph_proof.clone()),
                        disclosures: ToolDisclosures::default(),
                    },
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: crit_msg,
                    provenance: MessageProvenance::Model,
                    evidence: MessageEvidence {
                        continuity: Some(crit_proof.clone()),
                        disclosures: ToolDisclosures::default(),
                    },
                },
            ],
        },
        &wait,
    )?;

    let _ = h
        .loop_svc()
        .run(
            submit_req(conv, InputId::generate(), ItemId::generate(), "final user"),
            CancellationToken::new(),
        )
        .await?;

    let req = &h.inference.requests()?[0];
    // C9-A05 / H39: exact committed chronology is preserved verbatim even when
    // message 1 is CacheClass::Ephemeral!
    // Order: [0: system, 1: ephemeral hint, 2: critical assistant, 3: final user].
    assert_eq!(req.messages.len(), 4);
    assert_eq!(req.messages[0].role, Role::System);
    assert!(req.messages[1].is_ephemeral());
    assert_eq!(req.messages[2].role, Role::Assistant);
    assert_eq!(req.messages[3].role, Role::User);
    // cache_boundaries stop at the leading non-ephemeral prefix [0..1] (never
    // spanning across the ephemeral message at index 1).
    assert_eq!(req.cache_boundaries, vec![1]);
    // MessageProof indices match exact chronological positions (1 and 2).
    assert_eq!(req.continuity.len(), 2);
    assert_eq!(req.continuity[0].index, 1);
    assert_eq!(req.continuity[0].proof, eph_proof);
    assert_eq!(req.continuity[1].index, 2);
    assert_eq!(req.continuity[1].proof, crit_proof);
    h.stop().await?;

    // 2. Capabilities WITHOUT Explicit cache and WITHOUT PromptCacheKey -> BOTH omitted!
    let h_off = Harness::start_custom(
        vec![inference::Response::Text("ok".into())],
        false,
        None,
        Some(catalog_with(caps(false, None, false)?)?),
        None,
        None,
    )
    .await?;
    let conv2 = h_off.create_conv(vec![])?;
    let _ = h_off
        .loop_svc()
        .run(
            submit_req(conv2, InputId::generate(), ItemId::generate(), "hi"),
            CancellationToken::new(),
        )
        .await?;
    let req_off = &h_off.inference.requests()?[0];
    assert_eq!(req_off.cache_boundaries, Vec::<u32>::new());
    assert!(req_off.cache_key.is_none());
    h_off.stop().await
}

#[tokio::test]
async fn h16_negative_mutation_of_instructions_via_append_changes_prefix_digest() -> R {
    let base = Instructions::new("Base engineering instructions.")?;
    let mutated = base.append("Extra workspace rule.")?;

    let h1 = Harness::start_custom(
        vec![inference::Response::Text("a".into())],
        false,
        None,
        None,
        None,
        Some(base),
    )
    .await?;
    let c1 = h1.create_conv(vec![])?;
    let o1 = h1
        .loop_svc()
        .run(
            submit_req(c1, InputId::generate(), ItemId::generate(), "hi"),
            CancellationToken::new(),
        )
        .await?;

    let h2 = Harness::start_custom(
        vec![inference::Response::Text("b".into())],
        false,
        None,
        None,
        None,
        Some(mutated),
    )
    .await?;
    let c2 = h2.create_conv(vec![])?;
    let o2 = h2
        .loop_svc()
        .run(
            submit_req(c2, InputId::generate(), ItemId::generate(), "hi"),
            CancellationToken::new(),
        )
        .await?;

    assert_ne!(
        o1.usage.attempts[0].prefix_digest,
        o2.usage.attempts[0].prefix_digest
    );
    h1.stop().await?;
    h2.stop().await
}
