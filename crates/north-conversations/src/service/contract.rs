//! The canonical Conversations service contract published to North.

use crate::service::writer::ConversationWriter;
use crate::store::ConversationStore;
use north_extension_api::ServiceContract;

/// Marker for the conversation storage service.
///
/// Consumers require this contract through the native extension context and
/// receive `Arc<dyn ConversationStore<Writer = ConversationWriter>>`.
pub struct ConversationsContract;

impl ServiceContract for ConversationsContract {
    type Service = dyn ConversationStore<Writer = ConversationWriter>;

    const ID: &'static str = "north.conversations.store";
    const VERSION: &'static str = "0.1.0";
}
