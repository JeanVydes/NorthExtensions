//! Native history seeds for the functional consumer.

use super::Scenario;
use norte_core::{CallId, Message, Part, Role, ToolCallPart, ToolName};
use north_conversations::{ItemId, NewMessage};
use north_extension_api::ExtensionError;

pub(super) fn messages(scenario: &Scenario) -> Result<Vec<NewMessage>, ExtensionError> {
    let kind = scenario.seed.as_deref();
    if kind == Some("misordered") {
        return Ok(vec![
            NewMessage {
                evidence: north_conversations::MessageEvidence::default(),
                id: ItemId::generate(),
                message: Message::tool(vec![norte_core::ToolResultPart::text(
                    CallId::new(),
                    "orphan result",
                )]),
                provenance: north_conversations::MessageProvenance::Extension {
                    extension: north_extension_api::ExtensionId::new("example.tool-provider-a")
                        .map_err(|_| ExtensionError::message("invalid provider"))?,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
            },
            NewMessage {
                evidence: north_conversations::MessageEvidence::default(),
                id: ItemId::generate(),
                message: Message::user("earlier turn"),
                provenance: north_conversations::MessageProvenance::User,
            },
        ]);
    }
    if !matches!(kind, Some("interrupted" | "partial")) {
        return Ok(Vec::new());
    }
    let call = |text: &str| -> Result<ToolCallPart, ExtensionError> {
        Ok(ToolCallPart {
            call_id: CallId::new(),
            name: ToolName::new("echo")
                .map_err(|_| ExtensionError::message("tool identity is invalid"))?,
            arguments: serde_json::from_str(text)
                .map_err(|_| ExtensionError::message("tool arguments are invalid"))?,
            continuity: None,
        })
    };
    let first = call(r#"{"text":"first"}"#)?;
    let mut assistant = vec![Part::ToolCall(first.clone())];
    if kind == Some("partial") {
        assistant.push(Part::ToolCall(call(r#"{"text":"second"}"#)?));
        let result = norte_core::ToolResultPart::text(first.call_id, "already committed");
        return Ok(vec![
            NewMessage {
                evidence: north_conversations::MessageEvidence::default(),
                id: ItemId::generate(),
                message: Message::user("earlier turn"),
                provenance: north_conversations::MessageProvenance::User,
            },
            NewMessage {
                evidence: north_conversations::MessageEvidence::default(),
                id: ItemId::generate(),
                message: Message::new(Role::Assistant, assistant),
                provenance: north_conversations::MessageProvenance::Model,
            },
            NewMessage {
                evidence: north_conversations::MessageEvidence {
                    continuity: None,
                    disclosures: north_conversations::ToolDisclosures::try_from(vec![
                        north_conversations::ToolDisclosure {
                            call: first.call_id,
                            tool: Some(north_tools::ToolId {
                                extension: north_extension_api::ExtensionId::new(
                                    "example.tool-provider-a",
                                )
                                .map_err(|_| ExtensionError::message("invalid provider"))?,
                                name: ToolName::new("echo")
                                    .map_err(|_| ExtensionError::message("invalid tool"))?,
                            }),
                        },
                    ])
                    .map_err(|_| ExtensionError::message("invalid disclosure"))?,
                },
                id: ItemId::generate(),
                message: Message::tool(vec![result]),
                provenance: north_conversations::MessageProvenance::Extension {
                    extension: north_extension_api::ExtensionId::new("example.tool-provider-a")
                        .map_err(|_| ExtensionError::message("invalid provider"))?,
                    visibility: north_conversations::ExtensionVisibility::Internal,
                },
            },
        ]);
    }
    Ok(vec![
        NewMessage {
            evidence: north_conversations::MessageEvidence::default(),
            id: ItemId::generate(),
            message: Message::user("earlier turn"),
            provenance: north_conversations::MessageProvenance::User,
        },
        NewMessage {
            evidence: north_conversations::MessageEvidence::default(),
            id: ItemId::generate(),
            message: Message::new(Role::Assistant, assistant),
            provenance: north_conversations::MessageProvenance::Model,
        },
    ])
}
