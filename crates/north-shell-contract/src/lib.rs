//! Public wire contract for `north.shell.query` and `north.shell.jobs`.
//!
//! This crate owns only the stable wire DTOs, identities and their exact
//! contract identities. It links no daemon, store, shell executor or extension
//! implementation, so a client adapter can consume it independently.

mod pty;
mod types;
mod types_terminal;

pub use pty::{PtySize, ShellCode, ShellControlKey, ShellMode, ShellProjection, TerminalView};
pub use types::{CancelOutcome, DetachOutcome, JobId, JobPhase, JobSummary, JobView, ShellError};
pub use types_terminal::{JobControl, JobQuery, JobResponse, TerminalInput};

/// Exact public operation name of read-only shell queries.
pub const QUERY_NAME: &str = "north.shell.query";
/// Exact public version of read-only shell queries.
pub const QUERY_VERSION: &str = "0.1.0";
/// Exact public operation name of shell job control.
pub const JOBS_NAME: &str = "north.shell.jobs";
/// Exact public version of shell job control.
pub const JOBS_VERSION: &str = "0.1.0";

/// Draft 2020-12 JSON Schema of `north.shell.query` input.
#[must_use]
pub fn query_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<JobQuery>()
}

/// Draft 2020-12 JSON Schema of `north.shell.jobs` input.
#[must_use]
pub fn jobs_input_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<JobControl>()
}

/// Draft 2020-12 JSON Schema of the serialized shell operation output.
#[must_use]
pub fn output_schema() -> schemars::Schema {
    schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator()
        .into_root_schema_for::<JobResponse>()
}
