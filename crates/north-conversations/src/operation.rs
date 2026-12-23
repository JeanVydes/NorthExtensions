//! Generic RAEP operations for conversation management:
//! - `north.conversations.create` (`Mutating`): create an empty conversation.
//! - `north.conversations.list` (`ReadOnly`): list conversations in order.
//! - `north.conversations.read` (`ReadOnly`): read a bounded entry page.

mod create;
mod list;
mod project;
mod read;

use crate::{ConversationStore, ConversationWriter, PageLimit, StoreError, Wait};
use north_conversations_contract::{
    CREATE_NAME, CREATE_VERSION, DEFAULT_LIMIT, LIST_NAME, LIST_VERSION, MAX_LIMIT, READ_NAME,
    READ_VERSION,
};
use north_operation_api::{
    ContractVersion, ExtensionName, InvocationContext, InvocationView, OperationContractId,
    OperationError, OperationRegistrar, OperationSource, ResourceRef, RuntimeError, ScopeCheck,
};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Shared store handle consumed by the conversation operations.
pub(crate) type Store = dyn ConversationStore<Writer = ConversationWriter>;

const WAIT_SECONDS: u64 = 10;

fn op_id(name: &str, version: &str) -> Result<OperationContractId, OperationError> {
    Ok(OperationContractId {
        name: ExtensionName::new(name).map_err(|_| OperationError::Unavailable)?,
        version: ContractVersion::new(version).map_err(|_| OperationError::Unavailable)?,
    })
}

/// Bounded wait used by every blocking conversation operation.
pub(crate) fn wait() -> Wait {
    Wait::new(Duration::from_secs(WAIT_SECONDS))
}

/// Validates that a supervised invocation targets a session.
pub(crate) fn check_invocation(invocation: &InvocationView) -> Result<(), RuntimeError> {
    if matches!(invocation.resource(), ResourceRef::Session(_)) {
        Ok(())
    } else {
        Err(RuntimeError::NotFound)
    }
}

/// Validates that a read-only invocation targets a session.
pub(crate) fn check_context(context: &InvocationContext) -> Result<(), RuntimeError> {
    if matches!(context.key().resource(), ResourceRef::Session(_)) {
        Ok(())
    } else {
        Err(RuntimeError::NotFound)
    }
}

/// Maps storage failures to transport-neutral runtime errors.
pub(crate) fn store_error(error: &StoreError) -> RuntimeError {
    match error {
        StoreError::InvalidInput(_) => RuntimeError::InvalidIdentifier,
        StoreError::NotFound { .. } | StoreError::SnapshotUnavailable => RuntimeError::NotFound,
        StoreError::AlreadyExists { .. } => RuntimeError::Conflict {
            reason: "conversation already exists".to_owned(),
        },
        StoreError::RetiredConversation { .. } => RuntimeError::Conflict {
            reason: "conversation was retired".to_owned(),
        },
        StoreError::OperationConflict { .. } => RuntimeError::Conflict {
            reason: "conversation operation conflict".to_owned(),
        },
        StoreError::LimitExceeded(_) => RuntimeError::Conflict {
            reason: "capacity".to_owned(),
        },
        StoreError::Cancelled => RuntimeError::Failed {
            message: "conversation operation was cancelled".to_owned(),
            retryable: false,
        },
        StoreError::TimedOut => RuntimeError::Failed {
            message: "conversation operation timed out".to_owned(),
            retryable: true,
        },
        StoreError::OutcomeUnknown { .. } => RuntimeError::OutcomeUnknown {
            message: "conversation operation outcome is unknown".to_owned(),
        },
        _ => RuntimeError::Failed {
            message: "conversation storage failed".to_owned(),
            retryable: false,
        },
    }
}

/// Validates a requested page size against the explicit contract range.
pub(crate) fn page_limit(requested: Option<usize>) -> Result<PageLimit, RuntimeError> {
    let size = requested.unwrap_or(DEFAULT_LIMIT);
    if !(PageLimit::MIN..=MAX_LIMIT).contains(&size) {
        return Err(RuntimeError::InvalidIdentifier);
    }
    PageLimit::new(size).map_err(|error| store_error(&error))
}

/// Derives a version-7 UUID deterministically from a domain label and seed.
pub(crate) fn derive_uuid(domain: &[u8], seed: &str) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(b"\0");
    hash.update(seed.as_bytes());
    let digest = hash.finalize();
    let mut bytes = [0_u8; 16];
    if let Some(head) = digest.get(..16) {
        for (target, source) in bytes.iter_mut().zip(head) {
            *target = *source;
        }
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        match index {
            6 => *byte = (*byte & 0x0f) | 0x70,
            8 => *byte = (*byte & 0x3f) | 0x80,
            _ => {}
        }
    }
    Uuid::from_bytes(bytes)
}

#[derive(Clone, Copy)]
enum OperationKind {
    Create,
    List,
    Read,
}

/// Generic [`OperationSource`] exposing conversation creation, listing and read.
pub struct ConversationOperationSource {
    store: Arc<Store>,
    kind: OperationKind,
    id: OperationContractId,
}

impl ConversationOperationSource {
    /// Builds the `north.conversations.create` operation source.
    ///
    /// # Errors
    /// Returns [`OperationError`] if the contract identifier is invalid.
    pub fn create_source(store: Arc<Store>) -> Result<Arc<dyn OperationSource>, OperationError> {
        source(store, OperationKind::Create, CREATE_NAME, CREATE_VERSION)
    }

    /// Builds the `north.conversations.list` operation source.
    ///
    /// # Errors
    /// Returns [`OperationError`] if the contract identifier is invalid.
    pub fn list_source(store: Arc<Store>) -> Result<Arc<dyn OperationSource>, OperationError> {
        source(store, OperationKind::List, LIST_NAME, LIST_VERSION)
    }

    /// Builds the `north.conversations.read` operation source.
    ///
    /// # Errors
    /// Returns [`OperationError`] if the contract identifier is invalid.
    pub fn read_source(store: Arc<Store>) -> Result<Arc<dyn OperationSource>, OperationError> {
        source(store, OperationKind::Read, READ_NAME, READ_VERSION)
    }
}

fn source(
    store: Arc<Store>,
    kind: OperationKind,
    name: &str,
    version: &str,
) -> Result<Arc<dyn OperationSource>, OperationError> {
    Ok(Arc::new(ConversationOperationSource {
        store,
        kind,
        id: op_id(name, version)?,
    }))
}

impl OperationSource for ConversationOperationSource {
    fn register(&self, registrar: &mut OperationRegistrar<'_>) -> Result<(), OperationError> {
        match self.kind {
            OperationKind::Create => registrar.register_supervised(create::CreateOperation {
                store: Arc::clone(&self.store),
                id: self.id.clone(),
            }),
            OperationKind::List => registrar.register_read_only(list::ListOperation {
                store: Arc::clone(&self.store),
                id: self.id.clone(),
            }),
            OperationKind::Read => registrar.register_read_only(read::ReadOperation {
                store: Arc::clone(&self.store),
                id: self.id.clone(),
            }),
        }
    }

    fn authorize(&self, check: &ScopeCheck) -> bool {
        check.operation.as_ref() == Some(&self.id)
            && match (&check.scope, &check.resource) {
                (
                    north_operation_api::Scope::Standard(
                        north_operation_api::StandardScope::Discover,
                    ),
                    ResourceRef::Server,
                ) => true,
                (north_operation_api::Scope::Extension(name), ResourceRef::Session(_)) => {
                    name == &self.id.name
                }
                _ => false,
            }
    }
}
