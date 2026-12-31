//! Message evidence follows the native record through storage operations.

#[path = "common/mod.rs"]
mod common;

use common::{Check, name, read_all, temp_store, wait};
use norte_core::{CallId, Message, Part, ToolResultPart};
use north_conversations::{
    ConversationId, ConversationStore, CreateConversation, ForkConversation, MessageBoundary,
    MessageEvidence, MessageProvenance, MessageRef, NewMessage, OperationId, RevertConversation,
    SegmentId, ToolDisclosure, ToolDisclosures, TransitionConversation,
};
use north_inference_api::ContinuityProof;
use north_tools::ToolId;

fn sample_evidence(call: CallId) -> Check<MessageEvidence> {
    Ok(MessageEvidence {
        continuity: Some(serde_json::from_slice::<ContinuityProof>(
            &serde_json::to_vec(&[7_u8; 32])?,
        )?),
        disclosures: ToolDisclosures::try_from(vec![ToolDisclosure {
            call,
            tool: Some(ToolId {
                extension: north_extension_api::ExtensionId::new("example.provider")?,
                name: norte_core::ToolName::new("read")?,
            }),
        }])?,
    })
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "verifies evidence persistence across fork, revert, and deletion in one scenario"
)]
fn evidence_survives_fork_revert_and_source_deletion() -> Check {
    let (_directory, store) = temp_store()?;
    let source = ConversationId::generate();
    let item = north_conversations::ItemId::generate();
    let call = CallId::new();
    let evidence = sample_evidence(call)?;
    let message = Message::tool(vec![ToolResultPart::text(call, "result")]);
    store.create(
        CreateConversation {
            id: source,
            operation_id: OperationId::generate(),
            name: name("source")?,
            messages: vec![NewMessage {
                id: item,
                message: message.clone(),
                provenance: MessageProvenance::Extension {
                    extension: north_extension_api::ExtensionId::new("example.provider")?,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
                evidence: evidence.clone(),
            }],
        },
        &wait(),
    )?;
    let reference = MessageRef {
        conversation_id: source,
        segment_id: SegmentId::root(source),
        item_id: item,
    };
    let fork = ConversationId::generate();
    assert!(
        store
            .fork(
                ForkConversation {
                    operation_id: OperationId::generate(),
                    source: reference,
                    boundary: MessageBoundary::Through,
                    destination: fork,
                    name: name("fork")?,
                },
                &wait()
            )?
            .is_some()
    );
    let mut writer = store
        .acquire_writer(source, &wait())?
        .ok_or("source writer")?;
    let successor = SegmentId::generate();
    store.transition(
        &mut writer,
        TransitionConversation {
            operation_id: OperationId::generate(),
            expected: north_conversations::ContentRevision::new(1),
            successor,
            messages: Vec::new(),
        },
        &wait(),
    )?;
    let reverted = SegmentId::generate();
    assert!(
        store
            .revert(
                &mut writer,
                RevertConversation {
                    operation_id: OperationId::generate(),
                    expected: north_conversations::ContentRevision::new(2),
                    source: reference,
                    boundary: MessageBoundary::Through,
                    successor: reverted,
                },
                &wait()
            )?
            .is_some()
    );
    let entries = read_all(&store, source, reverted)?;
    let reverted_entry = entries.first().ok_or("reverted message")?;
    assert_eq!(reverted_entry.evidence, evidence);
    assert_eq!(
        reverted_entry.provenance,
        MessageProvenance::Extension {
            extension: north_extension_api::ExtensionId::new("example.provider")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    store.delete(writer, &wait())?;
    let entries = read_all(&store, fork, SegmentId::root(fork))?;
    let entry = entries.first().ok_or("forked message")?;
    assert_eq!(entry.message, message);
    assert_eq!(entry.evidence, evidence);
    assert_eq!(
        entry.provenance,
        MessageProvenance::Extension {
            extension: north_extension_api::ExtensionId::new("example.provider")?,
            visibility: north_conversations::ExtensionVisibility::Internal
        }
    );
    assert!(
        entry
            .message
            .parts
            .iter()
            .any(|part| matches!(part, Part::ToolResult(_)))
    );
    Ok(())
}
