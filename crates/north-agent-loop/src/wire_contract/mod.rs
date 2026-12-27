//! Public wire contract for `north.agent-loop.execute` (`0.2.0`).
//!
//! This module owns the stable request, response, and observation-event DTOs
//! and their exact contract identity behind the `wire-contract` feature (which
//! `native` enables). Enabling `wire-contract` with `default-features = false`
//! avoids enabling `native` and `north-agent-loop`'s own optional runtime
//! dependencies (`north-operation-api`, `serde_ignored`, `sha2`, `tokio`,
//! `toml`); note that unconditional dependencies of `north-agent-loop`
//! (`north-conversations`, `norte-core`, etc.) remain in the transitive graph.
//!
//! The schemas used by RAEP are derived from these exact Rust types by
//! `schemars` at operation registration, so the server and every client share
//! one contractual source.

mod event;
mod request;
mod response;

pub use event::WireEvent;
pub use request::{
    WireCommand, WireDelivery, WireInputPart, WireMediaKind, WireMediaSource, WireWake,
};
pub use response::{
    WireAttempt, WireCancel, WireObservation, WireObservationPage, WireOutcome, WireReceipt,
    WireReference, WireResponse, WireUsage,
};

/// Exact public operation name of the Agent Loop RAEP contract.
pub const EXECUTE_NAME: &str = "north.agent-loop.execute";
/// Exact public version of the Agent Loop RAEP contract.
pub const EXECUTE_VERSION: &str = "0.2.0";

/// Draft 2020-12 JSON Schema of the operation input.
#[must_use]
pub fn execute_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<WireCommand>()
}

/// Draft 2020-12 JSON Schema of the serialized operation output.
#[must_use]
pub fn execute_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<WireResponse>()
}
