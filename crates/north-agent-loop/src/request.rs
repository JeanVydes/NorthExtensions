//! The typed input of one loop execution.

#[cfg(feature = "native")]
use crate::LoopError;
use north_agents::AgentId;
use north_conversations::{ConversationId, ItemId, OperationId};
use norte_core::Message;
#[cfg(feature = "native")]
use norte_core::{Part, Role};

/// One bounded conversational run requested by a consumer.
pub struct RunRequest {
    /// Existing conversation selected by the caller.
    pub conversation: ConversationId,
    /// Explicit agent identity; `None` uses the registry default.
    pub agent: Option<AgentId>,
    /// Stable identity of the initial user-message commit.
    pub operation: OperationId,
    /// Stable identity of the initial user message.
    pub item: ItemId,
    /// Complete native user message.
    pub message: Message,
}

#[cfg(feature = "native")]
impl RunRequest {
    /// Validates the whole message before any mutation.
    ///
    /// Only a user message made of native text and media parts is accepted.
    /// Assistant messages, tool results, fabricated tool calls, continuity
    /// material and system-role injection are rejected.
    pub(crate) fn validate(&self) -> Result<(), LoopError> {
        if self.message.role != Role::User || self.message.origin.is_some() {
            return Err(LoopError::InvalidInput);
        }
        if self.message.parts.is_empty() {
            return Err(LoopError::InvalidInput);
        }
        let mut has_content = false;
        for part in &self.message.parts {
            match part {
                Part::Text(text) => {
                    if text.continuity.is_some() {
                        return Err(LoopError::InvalidInput);
                    }
                    if !text.text.trim().is_empty() {
                        has_content = true;
                    }
                }
                Part::Media(_) => has_content = true,
                _ => return Err(LoopError::InvalidInput),
            }
        }
        if has_content {
            Ok(())
        } else {
            Err(LoopError::InvalidInput)
        }
    }
}
