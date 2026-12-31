//! Public wire contracts for `north.agent-loop.execute` (`0.3.0`) and
//! `north.agent-loop.catalog` (`0.1.0`).
//!
//! Enabling `wire-contract` with `default-features = false` resolves only
//! `schemars` and `serde` — with zero `tokio`, `tokio-util`, `north-*`,
//! `norte-*`, or `raep-*` dependencies in the resolved normal graph
//! (enforced by `scripts/architecture.py`).

mod catalog;
mod event;
mod query;
mod request;
mod response;

pub use catalog::{
    CATALOG_NAME, CATALOG_VERSION, WireAgentInfo, WireBindingInfo, WireCatalogRequest,
    WireCatalogResponse, WireModalityLimit, WireReasoningCaps, WireSessionPolicy, WireToolInfo,
    catalog_input_schema, catalog_output_schema,
};
pub use event::{WireBudgetConfidence, WireEvent, WireToolStream};
pub use query::{
    QUERY_NAME, QUERY_VERSION, WireQueryCommand, query_input_schema, query_output_schema,
};
pub use request::{
    WireCommand, WireDelivery, WireInputPart, WireMediaKind, WireMediaSource, WireModelOverride,
    WireReasoningOverride, WireWake,
};
pub use response::{
    WireAttempt, WireCancel, WireObservation, WireObservationPage, WireOutcome, WireReceipt,
    WireReference, WireResponse, WireUsage,
};

/// Exact public operation name of the Agent Loop execution RAEP contract.
pub const EXECUTE_NAME: &str = "north.agent-loop.execute";
/// Exact public version of the Agent Loop execution RAEP contract.
pub const EXECUTE_VERSION: &str = "0.3.0";

/// Draft 2020-12 JSON Schema of the execute operation input.
#[must_use]
pub fn execute_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<WireCommand>()
}

/// Draft 2020-12 JSON Schema of the serialized execute operation output.
#[must_use]
pub fn execute_output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<WireResponse>()
}
