//! Independent validated identities and scalar values for conversations.

use crate::error::{InvalidInput, MAX_NAME_BYTES, StoreError};
use std::fmt::{Display, Formatter};
use std::num::NonZeroUsize;
use std::str::FromStr;
use uuid::Uuid;

macro_rules! uuid_identity {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// Generates a fresh version 7 identity.
            #[must_use]
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }

            /// Validates an existing UUID as this identity.
            ///
            /// Only version 7 (sortable, time-ordered) UUIDs belong to this
            /// contract; the nil UUID and every other version are rejected.
            ///
            /// # Errors
            ///
            /// Returns `InvalidInput::InvalidIdentity` for nil or
            /// non-version-7 values.
            pub fn from_uuid(value: Uuid) -> Result<Self, StoreError> {
                if value.is_nil() || value.get_version_num() != 7 {
                    Err(StoreError::InvalidInput(InvalidInput::InvalidIdentity))
                } else {
                    Ok(Self(value))
                }
            }

            /// The wrapped UUID.
            #[must_use]
            pub fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }

        impl Display for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
                Display::fmt(&self.0, formatter)
            }
        }

        impl FromStr for $name {
            type Err = StoreError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                let parsed = Uuid::parse_str(value)
                    .map_err(|_| StoreError::InvalidInput(InvalidInput::InvalidIdentity))?;
                Self::from_uuid(parsed)
            }
        }

        impl TryFrom<Uuid> for $name {
            type Error = StoreError;

            fn try_from(value: Uuid) -> Result<Self, Self::Error> {
                Self::from_uuid(value)
            }
        }
    };
}

uuid_identity!(ConversationId, "Identity of one logical conversation.");
uuid_identity!(SegmentId, "Identity of one segment file of a conversation.");
uuid_identity!(ItemId, "Identity of one stored record.");
uuid_identity!(OperationId, "Identity of one logical modification attempt.");

impl SegmentId {
    /// The root segment of `conversation`: explicitly the same UUID.
    #[must_use]
    pub fn root(conversation: ConversationId) -> Self {
        Self(*conversation.as_uuid())
    }
}

macro_rules! counter {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u64);

        impl $name {
            /// The zero value.
            pub const ZERO: Self = Self(0);

            /// Wraps a raw counter value.
            #[must_use]
            pub const fn new(value: u64) -> Self {
                Self(value)
            }

            /// The raw counter value.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            /// The next counter value.
            ///
            /// # Errors
            ///
            /// Returns `StoreError::Overflow` at `u64::MAX`.
            pub fn incremented(self) -> Result<Self, StoreError> {
                self.0.checked_add(1).map(Self).ok_or(StoreError::Overflow)
            }
        }
    };
}

counter!(Revision, "Logical version of a whole conversation.");
counter!(
    ContentRevision,
    "Version of the operative history of a conversation."
);
counter!(
    Sequence,
    "Physical position of a record within one segment."
);

/// A caller-supplied conversation name, stored exactly as accepted.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConversationName(String);

impl ConversationName {
    /// Validates and stores a name.
    ///
    /// The name must be 1..=256 bytes, must not consist only of whitespace,
    /// and must not contain control characters. It is never normalized and
    /// never used as a filesystem path component.
    ///
    /// # Errors
    ///
    /// Returns `InvalidInput::InvalidName` when a rule is violated.
    pub fn new(value: impl Into<String>) -> Result<Self, StoreError> {
        let value = value.into();
        let invalid = value.is_empty()
            || value.len() > MAX_NAME_BYTES
            || value.trim().is_empty()
            || value.chars().any(char::is_control);
        if invalid {
            Err(StoreError::InvalidInput(InvalidInput::InvalidName))
        } else {
            Ok(Self(value))
        }
    }

    /// The name exactly as supplied.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Display for ConversationName {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Number of entries in one read or listing page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageLimit(NonZeroUsize);

impl PageLimit {
    /// Smallest permitted page.
    pub const MIN: usize = 1;
    /// Largest permitted page.
    pub const MAX: usize = 256;

    /// Validates a page size.
    ///
    /// # Errors
    ///
    /// Returns `InvalidInput::InvalidPageLimit` outside `1..=256`.
    pub fn new(value: usize) -> Result<Self, StoreError> {
        if (Self::MIN..=Self::MAX).contains(&value) {
            match NonZeroUsize::new(value) {
                Some(nonzero) => Ok(Self(nonzero)),
                None => Err(StoreError::InvalidInput(InvalidInput::InvalidPageLimit)),
            }
        } else {
            Err(StoreError::InvalidInput(InvalidInput::InvalidPageLimit))
        }
    }

    /// The validated page size.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }
}
