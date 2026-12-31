//! Exhaustive 8-transition multi-model reasoning projection regression tests.

use super::project_message_for_target;
use norte_core::{
    ContinuityScope, ContinuityToken, FinishReason, GenerationCapabilities, GenerationId, Message,
    MessageOrigin, MessageStatus, ModelId, ModelRef, Part, ProviderId, Reasoning, ReasoningPart,
    ReasoningRequest, ReasoningVisibility, Role, TextPart, Usage, WireFamily,
};
use north_inference_api::BindingDescriptor;
use north_selection::BindingAlias;

fn model(provider: &str, name: &str) -> ModelRef {
    ModelRef::new(
        ProviderId::new(provider).expect("provider"),
        ModelId::new(name).expect("model"),
    )
}

fn binding(alias: &str, provider: &str, name: &str, supports_reasoning: bool) -> BindingDescriptor {
    let caps = GenerationCapabilities::builder()
        .reasoning(
            Reasoning::builder()
                .supported(supports_reasoning)
                .build()
                .expect("reasoning"),
        )
        .build()
        .expect("caps");
    BindingDescriptor {
        alias: BindingAlias::new(alias).expect("alias"),
        model: model(provider, name),
        capabilities: caps,
    }
}

fn origin(from: ModelRef) -> MessageOrigin {
    MessageOrigin::new(
        from,
        GenerationId::new(),
        FinishReason::Stop,
        Usage::default(),
        MessageStatus::Complete,
    )
}

fn token_for(from: ModelRef) -> ContinuityToken {
    ContinuityToken::new(
        WireFamily::new("vendor.wire").expect("family"),
        ContinuityScope::Exact(from),
        1,
        b"opaque-bytes".to_vec(),
    )
}

fn assistant_with(from: ModelRef, reasoning: ReasoningPart, answer: Option<&str>) -> Message {
    let mut parts = vec![Part::Reasoning(reasoning)];
    if let Some(text) = answer {
        parts.push(Part::Text(TextPart::new(text)));
    }
    let mut msg = Message::new(Role::Assistant, parts);
    msg.origin = Some(origin(from));
    msg
}

#[test]
fn all_eight_reasoning_transitions_are_fail_closed() {
    let a = model("p", "a");
    let b = model("p", "b");
    let b_plain = binding("b-plain", "p", "a", true);
    let b_other = binding("b-other", "p", "b", true);
    let b_no_reason = binding("b-none", "p", "a", false);

    let plain = assistant_with(
        a.clone(),
        ReasoningPart {
            visibility: ReasoningVisibility::Full,
            text: "plain thought".to_owned(),
            continuity: None,
        },
        Some("ans"),
    );
    let encrypted = assistant_with(
        a.clone(),
        ReasoningPart {
            visibility: ReasoningVisibility::Full,
            text: "enc thought".to_owned(),
            continuity: Some(token_for(a.clone())),
        },
        Some("ans"),
    );
    let summary = assistant_with(
        a.clone(),
        ReasoningPart {
            visibility: ReasoningVisibility::Summary,
            text: "sum thought".to_owned(),
            continuity: None,
        },
        Some("ans"),
    );
    let redacted = assistant_with(
        a,
        ReasoningPart {
            visibility: ReasoningVisibility::Redacted,
            text: String::new(),
            continuity: None,
        },
        None,
    );

    // 1. Plain -> Plain (same model, enabled) keeps Full reasoning.
    let (p1, proof1) =
        project_message_for_target(&plain, false, &b_plain, ReasoningRequest::Automatic);
    assert!(!proof1);
    assert!(p1.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));

    // 2. Plain -> Encrypted (different model) drops reasoning.
    let (p2, proof2) =
        project_message_for_target(&plain, false, &b_other, ReasoningRequest::Automatic);
    assert!(!proof2);
    assert!(!p2.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));

    // 3. Encrypted -> Encrypted (same model WITH proof) keeps verbatim + proof.
    let (p3, proof3) =
        project_message_for_target(&encrypted, true, &b_plain, ReasoningRequest::Automatic);
    assert!(proof3);
    assert_eq!(p3.parts, encrypted.parts);
    // Without proof, fails closed.
    let (p3_no_proof, proof3_no) =
        project_message_for_target(&encrypted, false, &b_plain, ReasoningRequest::Automatic);
    assert!(!proof3_no);
    assert!(p3_no_proof.parts.iter().all(|p| p.continuity().is_none()));
    assert!(
        !p3_no_proof
            .parts
            .iter()
            .any(|p| matches!(p, Part::Reasoning(_)))
    );

    // 4. Encrypted -> Encrypted (other model) drops reasoning + strips continuity.
    let (p4, proof4) =
        project_message_for_target(&encrypted, true, &b_other, ReasoningRequest::Automatic);
    assert!(!proof4);
    assert!(p4.parts.iter().all(|p| p.continuity().is_none()));
    assert!(!p4.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));

    // 5. Encrypted -> Plain (other model) drops reasoning + strips continuity.
    let (p5, proof5) =
        project_message_for_target(&encrypted, false, &b_other, ReasoningRequest::Automatic);
    assert!(!proof5);
    assert!(p5.parts.iter().all(|p| p.continuity().is_none()));
    assert!(!p5.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));

    // 6. Summary -> Plain drops Summary on replay.
    let (p6, _) =
        project_message_for_target(&summary, false, &b_plain, ReasoningRequest::Automatic);
    assert!(!p6.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));

    // 7. Summary -> Encrypted drops Summary on replay.
    let (p7, _) =
        project_message_for_target(&summary, false, &b_other, ReasoningRequest::Automatic);
    assert!(!p7.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));

    // 8. Any -> no-reasoning (!supported OR Disabled) drops everything + omits proof.
    for msg in [&plain, &encrypted, &summary, &redacted] {
        let (pn, pr_n) =
            project_message_for_target(msg, true, &b_no_reason, ReasoningRequest::Automatic);
        assert!(!pr_n);
        assert!(!pn.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));
        assert!(pn.parts.iter().all(|p| p.continuity().is_none()));

        let (pd, pr_d) =
            project_message_for_target(msg, true, &b_plain, ReasoningRequest::Disabled);
        assert!(!pr_d);
        assert!(!pd.parts.iter().any(|p| matches!(p, Part::Reasoning(_))));
        assert!(pd.parts.iter().all(|p| p.continuity().is_none()));
    }
    // Redacted-only message projects to empty parts so inference_request skips it.
    let (empty, _) =
        project_message_for_target(&redacted, false, &b_plain, ReasoningRequest::Automatic);
    assert_eq!(empty.parts, [] as [Part; 0]);
    let _ = b;
}

#[test]
fn nested_tool_result_continuity_and_reasoning_are_fail_closed() {
    use super::project_history;
    use norte_core::{CallId, ToolResultPart};
    use north_conversations::MessageEvidence;
    use north_inference_api::ContinuityProof;

    let a = model("p", "a");
    let b_same = binding("same", "p", "a", true);
    let b_other = binding("other", "p", "b", true);
    let b_none = binding("none", "p", "a", false);
    let tok = token_for(a.clone());

    let nested_cont = Part::ToolResult(ToolResultPart {
        call_id: CallId::new(),
        is_error: false,
        parts: vec![Part::Text(TextPart {
            text: "tool-out".to_owned(),
            citations: Vec::new(),
            continuity: Some(tok),
        })],
        structured: None,
    });
    let mut msg = Message::new(Role::Tool, vec![nested_cont]);
    msg.origin = Some(origin(a.clone()));

    // Same model with proof & reasoning enabled preserves nested token + proof.
    let (keep, keep_proof) =
        project_message_for_target(&msg, true, &b_same, ReasoningRequest::Automatic);
    assert!(keep_proof);
    assert!(keep.parts.iter().any(Part::has_continuity));

    // Same model without proof strips nested token and omits proof.
    let (no_p, no_p_flag) =
        project_message_for_target(&msg, false, &b_same, ReasoningRequest::Automatic);
    assert!(!no_p_flag);
    assert!(!no_p.parts.iter().any(Part::has_continuity));

    // Different model, unsupported target, or Disabled strips nested token recursively.
    for (target, req) in [
        (&b_other, ReasoningRequest::Automatic),
        (&b_none, ReasoningRequest::Automatic),
        (&b_same, ReasoningRequest::Disabled),
    ] {
        let (proj, flag) = project_message_for_target(&msg, true, target, req);
        assert!(!flag);
        assert!(!proj.parts.iter().any(Part::has_continuity));
        assert!(msg.parts.iter().any(Part::has_continuity));
    }

    // Nested Part::Reasoning inside ToolResult dropped on model change invalidates proof.
    let nested_r = Part::ToolResult(ToolResultPart {
        call_id: CallId::new(),
        is_error: false,
        parts: vec![
            Part::Reasoning(ReasoningPart {
                visibility: ReasoningVisibility::Full,
                text: "inner".to_owned(),
                continuity: None,
            }),
            Part::Text(TextPart::new("visible")),
        ],
        structured: None,
    });
    let mut msg_r = Message::new(Role::Tool, vec![nested_r]);
    msg_r.origin = Some(origin(a.clone()));
    let (proj_r, flag_r) =
        project_message_for_target(&msg_r, true, &b_other, ReasoningRequest::Automatic);
    assert!(!flag_r);
    assert!(matches!(
        &proj_r.parts[0],
        Part::ToolResult(res) if res.parts.len() == 1 && matches!(res.parts[0], Part::Text(_))
    ));

    // Redacted-only message before a retained message keeps MessageProof.index aligned.
    let redacted = assistant_with(
        a,
        ReasoningPart {
            visibility: ReasoningVisibility::Redacted,
            text: String::new(),
            continuity: None,
        },
        None,
    );
    let proof: ContinuityProof =
        serde_json::from_slice(&serde_json::to_vec(&[9_u8; 32]).expect("json")).expect("proof");
    let (messages, continuity, _) = project_history(
        &[redacted, Message::assistant("kept")],
        &[
            MessageEvidence::default(),
            MessageEvidence {
                continuity: Some(proof.clone()),
                ..Default::default()
            },
        ],
        &b_same,
        ReasoningRequest::Automatic,
        Message::system("sys"),
    );
    assert_eq!(messages.len(), 2);
    assert_eq!(continuity.len(), 1);
    assert_eq!(continuity[0].index, 1);
    assert_eq!(continuity[0].proof, proof);
}
