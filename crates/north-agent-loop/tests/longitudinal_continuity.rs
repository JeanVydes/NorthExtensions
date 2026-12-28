//! Longitudinal continuity bounds, nested continuity stripping, >64-segment
//! reconciliation, and unaccounted compaction usage witnesses
//! (`H20`, `H21`, `H25`, `H26`, `CACHE-R04`, `CACHE-R05`).
#![cfg(feature = "native")]

mod support;

#[path = "compaction_support/mod.rs"]
mod compaction_harness;

use compaction_harness::{Harness, PlanFn, budget_snap, submit_req};
use norte_core::{
    CallId, ContinuityScope, ContinuityToken, Message, Part, Role, TextPart, ToolCallPart,
    ToolResultPart, WireFamily,
};
use north_agent_loop::{ContextStrategyKind, ContextTransition, InputId, LoopError};
use north_conversations::{
    ItemId, MessageEvidence, MessageProvenance, NewMessage, OperationId, SegmentId, Wait,
};
use north_extension_api::ExtensionId;
use north_inference_api::ContinuityLimits;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use support::{R, inference};
use tokio_util::sync::CancellationToken;

fn token(tag: &[u8]) -> R<ContinuityToken> {
    Ok(ContinuityToken::new(
        WireFamily::new("openai.responses")?,
        ContinuityScope::Any,
        1,
        tag.to_vec(),
    ))
}

fn nested_tool_result_with_continuity(call_id: CallId, tag: &[u8]) -> R<Message> {
    Ok(Message::tool(vec![ToolResultPart {
        call_id,
        parts: vec![
            Part::Text(TextPart {
                text: "tool output 1".into(),
                citations: Vec::new(),
                continuity: Some(token(tag)?),
            }),
            Part::Text(TextPart {
                text: "tool output 2".into(),
                citations: Vec::new(),
                continuity: Some(token(b"nested-extra")?),
            }),
        ],
        structured: None,
        is_error: false,
    }]))
}

fn seed_history(call_id: CallId) -> R<(Message, Message)> {
    let assistant = Message::new(
        Role::Assistant,
        vec![
            Part::Text(TextPart {
                text: "a".into(),
                citations: Vec::new(),
                continuity: Some(token(b"t1")?),
            }),
            Part::ToolCall(ToolCallPart {
                call_id,
                name: "echo".parse()?,
                arguments: serde_json::from_str("{}")?,
                continuity: None,
            }),
        ],
    );
    Ok((
        assistant,
        nested_tool_result_with_continuity(call_id, b"nested-2")?,
    ))
}

#[tokio::test]
async fn h20_continuity_limit_blocks_oversized_request_without_compaction() -> R {
    let call_id = CallId::new();
    let tight_limits = ContinuityLimits {
        max_tokens: 2,
        max_token_bytes: 64 * 1024,
    };
    let (assistant_msg, tool_msg) = seed_history(call_id)?;
    let h_no_cmp = Harness::start_custom(
        vec![inference::Response::Text("should not run".into())],
        false,
        None,
        None,
        Some(tight_limits),
        None,
    )
    .await?;
    let conv_fail = h_no_cmp.create_conv(vec![
        (
            ItemId::generate(),
            Message::user("seed prompt"),
            MessageProvenance::User,
        ),
        (ItemId::generate(), assistant_msg, MessageProvenance::Model),
        (
            ItemId::generate(),
            tool_msg,
            MessageProvenance::Extension {
                extension: ExtensionId::new("north.agent-loop")?,
                visibility: north_conversations::ExtensionVisibility::Internal,
            },
        ),
    ])?;
    let err = h_no_cmp
        .loop_svc()
        .run(
            submit_req(conv_fail, InputId::generate(), ItemId::generate(), "go"),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LoopError::HistoryLimit));
    assert_eq!(h_no_cmp.inference.requests()?.len(), 0);
    h_no_cmp.stop().await
}

#[tokio::test]
async fn h21_nested_continuity_counted_and_stripped_across_compaction() -> R {
    let call_id = CallId::new();
    let tight_limits = ContinuityLimits {
        max_tokens: 2,
        max_token_bytes: 64 * 1024,
    };
    let (assistant_msg, tool_msg) = seed_history(call_id)?;
    let observed_tokens = Arc::new(AtomicUsize::new(0));
    let obs_clone = Arc::clone(&observed_tokens);
    let comp_ext = ExtensionId::new("example.compaction")?;
    let plan: PlanFn = Box::new(move |req| {
        obs_clone.store(req.continuity_token_count, Ordering::SeqCst);
        assert_eq!(req.max_continuity_tokens, 2);
        Ok(Some(ContextTransition {
            operation_id: OperationId::generate(),
            expected: req.content_revision,
            successor: SegmentId::generate(),
            covered_prefix_len: 1,
            replacement: vec![NewMessage {
                id: ItemId::generate(),
                message: Message::user("[compacted continuity prefix]"),
                provenance: MessageProvenance::Extension {
                    extension: comp_ext.clone(),
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
                evidence: MessageEvidence::default(),
            }],
            compaction_usage: None,
            strategy: ContextStrategyKind::Boundary,
            budget: budget_snap(),
        }))
    });

    let h_ok = Harness::start_custom(
        vec![inference::Response::Text("post-compaction ok".into())],
        true,
        Some(plan),
        None,
        Some(tight_limits),
        None,
    )
    .await?;
    let conv_ok = north_conversations::ConversationId::generate();
    h_ok.store().create(
        north_conversations::CreateConversation {
            id: conv_ok,
            operation_id: OperationId::generate(),
            name: north_conversations::ConversationName::new("nested-strip")?,
            messages: vec![
                NewMessage {
                    id: ItemId::generate(),
                    message: Message::user("seed prompt"),
                    provenance: MessageProvenance::User,
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: assistant_msg,
                    provenance: MessageProvenance::Model,
                    evidence: MessageEvidence::default(),
                },
                NewMessage {
                    id: ItemId::generate(),
                    message: tool_msg,
                    provenance: MessageProvenance::Extension {
                        extension: ExtensionId::new("north.agent-loop")?,
                        visibility: north_conversations::ExtensionVisibility::Internal,
                    },
                    evidence: MessageEvidence {
                        continuity: None,
                        disclosures: north_conversations::ToolDisclosures::try_from(vec![
                            north_conversations::ToolDisclosure {
                                call: call_id,
                                tool: Some(north_tools::ToolId {
                                    extension: ExtensionId::new("example.tools")?,
                                    name: norte_core::ToolName::new("echo")?,
                                }),
                            },
                        ])?,
                    },
                },
            ],
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    let out = h_ok
        .loop_svc()
        .run(
            submit_req(conv_ok, InputId::generate(), ItemId::generate(), "go"),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(out.termination, north_agent_loop::RunTermination::Completed);
    assert_eq!(observed_tokens.load(Ordering::SeqCst), 3);
    // Surviving nested ToolResult message sent to inference has ZERO continuity tokens!
    let sent = &h_ok.inference.requests()?[0].messages;
    assert!(
        sent.iter().all(|m| !m.has_continuity()),
        "nested continuity must be stripped across compaction boundary"
    );
    h_ok.stop().await
}
