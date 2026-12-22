//! Tool contribution, discovery, selection and composition contract.
//!
//! Extensions publish [`ToolProvider`] services; consumers collect the
//! authenticated providers into one immutable [`ToolSnapshot`] and compose
//! the native [`norte_core::ToolRegistry`] from an explicit selection. This
//! crate owns no process, worker, database or tool implementation, and North
//! never interprets tool behavior.

mod adapter;
pub mod composition;
pub mod contribution;
pub mod discovery;
pub mod error;
pub mod identity;
pub mod notifications;
pub mod provider;
mod resolved;
pub mod selection;

pub use adapter::ToolAccess;
pub use composition::{AvailableTool, ToolSnapshot};
pub use contribution::ToolContribution;
pub use discovery::DiscoveryLimits;
pub use error::{ToolCompositionError, ToolProviderError};
pub use identity::{InvalidGroupId, ToolGroupId, ToolId};
pub use notifications::{
    DEFAULT_NOTIFICATION_CAPACITY, NotificationAck, ToolNotification, ToolNotificationContract,
    ToolNotificationSource,
};
pub use provider::{ToolProvider, ToolProviderContract};
pub use resolved::ComposedTools;
pub use selection::{ToolAlias, ToolSelection, ToolSelector};
