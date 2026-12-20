//! Typed service contracts and the backend-independent writer handle.

#[cfg(feature = "jsonl")]
pub(crate) mod adapter;
pub mod contract;
pub mod writer;
