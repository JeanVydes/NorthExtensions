//! Native production Agent Loop extension.
//!
//! `north-agent-loop` orchestrates conversational executions over North's
//! native contracts: `north-agents` (inert agent definitions),
//! `north-conversations` (persistent native message history with typed
//! provenance), `north-inference-api` (supervised streaming inference and
//! continuity), `north-tools` (authentic tool snapshots), and
//! `north-operation-api` (generic RAEP operation exposure).
//!
//! It owns execution lifecycle, per-conversation scheduling and fairness,
//! interactive input admission (`Submit`, `Steer`, `Enqueue`, `Interrupt`),
//! linearized terminal boundaries, bounded settlement separated from ordinary
//! cancellation, bounded cursor-based observation, transient retry policy,
//! correlated usage accounting, and consumer-scoped external input admission
//! via [`ExternalInputContract`].
//!
//! Features:
//! - `wire-contract`: pure DTOs and Draft 2020-12 schema helpers (`schemars` and
//!   `serde` only; zero `tokio`, `tokio-util`, `north-*`, `norte-*`, or
//!   `raep-*` dependencies).
//! - `contract`: service traits, typed domain models, and execution contracts
//!   consumed by companion extensions such as `north-compaction`.
//! - `native` (default): full Agent Loop runtime extension (`contract` +
//!   `wire-contract` + host/operation wiring).

#[cfg(feature = "contract")]
mod context_manager;
#[cfg(feature = "contract")]
mod contract;
#[cfg(feature = "contract")]
mod error;
#[cfg(feature = "contract")]
mod identity;
#[cfg(feature = "contract")]
mod observe;
#[cfg(feature = "contract")]
mod outcome;
#[cfg(feature = "contract")]
mod request;

#[cfg(feature = "native")]
mod config;
#[cfg(feature = "native")]
mod coordinator;
#[cfg(feature = "native")]
mod disclosure;
#[cfg(feature = "native")]
mod execution;
#[cfg(feature = "native")]
mod extension;
#[cfg(feature = "native")]
mod external;
#[cfg(feature = "native")]
mod limits;
#[cfg(feature = "native")]
mod notifications;
#[cfg(feature = "native")]
mod operation;
#[cfg(feature = "native")]
mod persistence;
#[cfg(feature = "native")]
mod projection;
#[cfg(feature = "native")]
mod retry;
#[cfg(feature = "native")]
mod ring;
#[cfg(feature = "native")]
mod service;
#[cfg(feature = "wire-contract")]
pub mod wire_contract;

#[cfg(feature = "native")]
pub use extension::extension;

#[cfg(feature = "contract")]
pub use context_manager::{
    BudgetMeasurement, ContextBudgetSnapshot, ContextManager, ContextManagerContract,
    ContextManagerError, ContextPrepareRequest, ContextStrategyKind, ContextTransition,
};
#[cfg(feature = "contract")]
pub use contract::{AgentLoopContract, ExternalInputContract};
#[cfg(feature = "contract")]
pub use error::LoopError;
#[cfg(feature = "contract")]
pub use identity::{InputId, LoopExecutionId, ObservationCursor};
#[cfg(feature = "contract")]
pub use observe::{
    BudgetConfidence, ObservationEvent, ObservationPage, ObservationRecord, ObserveRequest,
    RetryReason, ToolSettlementKind, ToolStreamKind,
};
#[cfg(feature = "contract")]
pub use outcome::{
    AttemptStatus, ExecutionPhase, ExecutionUsage, InferenceAttemptRecord, NotificationDropStats,
    RunOutcome, RunTermination,
};
#[cfg(feature = "contract")]
pub use request::{
    CancelOutcome, CancelTarget, DeliveryPolicy, ExternalInputRequest, ReconciliationState,
    RemovePendingOutcome, SubmitDisposition, SubmitReceipt, SubmitRequest, WakePolicy,
};

#[cfg(feature = "contract")]
pub use service_traits::{AgentLoop, ExternalInput};

#[cfg(feature = "contract")]
mod service_traits {
    use super::{
        CancelOutcome, CancelTarget, ExternalInputRequest, InputId, LoopError, LoopExecutionId,
        NotificationDropStats, ObservationPage, ObserveRequest, RemovePendingOutcome, RunOutcome,
        SubmitReceipt, SubmitRequest,
    };
    use north_conversations::ConversationId;
    use tokio_util::sync::CancellationToken;

    /// One installed Agent Loop service, consumed by other extensions or
    /// exposed through the host's generic RAEP operation boundary.
    #[async_trait::async_trait]
    pub trait AgentLoop: Send + Sync {
        /// Admits an interactive human/user input according to its
        /// [`DeliveryPolicy`](crate::DeliveryPolicy) and
        /// [`WakePolicy`](crate::WakePolicy), returning immediately with an
        /// admission or reconciliation [`SubmitReceipt`].
        ///
        /// Dropping the caller after admission does not abandon or cancel owned
        /// execution.
        ///
        /// # Errors
        /// Returns a typed error on invalid input/policy, capacity or pending
        /// queue exhaustion, or shutdown.
        async fn submit(&self, request: SubmitRequest) -> Result<SubmitReceipt, LoopError>;

        /// Requests explicit cancellation of a specific execution or the
        /// currently active execution on a conversation.
        ///
        /// A stale [`LoopExecutionId`] never cancels a newer execution.
        ///
        /// # Errors
        /// Returns a typed error only if internal coordination state is
        /// unavailable.
        async fn cancel(&self, target: CancelTarget) -> Result<CancelOutcome, LoopError>;

        /// Removes an unconsumed pending input owned by the interactive caller.
        ///
        /// # Errors
        /// Returns a typed error only if internal coordination state is
        /// unavailable.
        async fn remove_pending(
            &self,
            conversation: ConversationId,
            input: InputId,
        ) -> Result<RemovePendingOutcome, LoopError>;

        /// Reads a bounded page of observations for a live or retained
        /// execution, enabling live streaming observation and reconnection
        /// without duplicate execution.
        ///
        /// # Errors
        /// Returns [`LoopError::ExecutionNotFound`] if the execution is unknown
        /// or was evicted from bounded retention.
        async fn observe(&self, request: ObserveRequest) -> Result<ObservationPage, LoopError>;

        /// Returns the currently active execution on `conversation`, if any.
        ///
        /// # Errors
        /// Returns a typed error only if internal coordination state is
        /// unavailable.
        async fn active_execution(
            &self,
            conversation: ConversationId,
        ) -> Result<Option<LoopExecutionId>, LoopError>;

        /// Awaits the settled terminal [`RunOutcome`] of an admitted execution.
        ///
        /// Dropping this future does not cancel the owned execution; use
        /// [`Self::cancel`] to stop an execution explicitly.
        ///
        /// # Errors
        /// Returns [`LoopError::ExecutionNotFound`] if the execution is unknown
        /// or evicted, or the execution's terminal [`LoopError`] if it
        /// terminated with an error.
        async fn await_execution(
            &self,
            execution: LoopExecutionId,
        ) -> Result<RunOutcome, LoopError>;

        /// Submits an input and awaits its execution to terminal settlement.
        ///
        /// If `cancellation` fires while awaiting, this method signals explicit
        /// cancellation to the admitted execution and still waits for bounded
        /// settlement before returning.
        ///
        /// # Errors
        /// Returns any admission or terminal execution error.
        async fn run(
            &self,
            request: SubmitRequest,
            cancellation: CancellationToken,
        ) -> Result<RunOutcome, LoopError>;

        /// Returns exact counts of dropped tool notifications separated between
        /// producer-side and consumer-side boundaries.
        ///
        /// # Errors
        /// Returns [`LoopError::Unauthorized`] if the caller is not authorized.
        fn dropped_notifications(&self) -> Result<NotificationDropStats, LoopError>;
    }

    /// Consumer-scoped handle for authenticated extension-originated inputs.
    ///
    /// Obtained via [`ExternalInputContract`](crate::ExternalInputContract)
    /// (`publish_scoped`). Every handle is permanently bound by North to the
    /// consuming extension's authentic `ExtensionId`. Committed messages always
    /// carry `MessageProvenance::Extension(authenticated_id)` while preserving
    /// native `Role::User`.
    #[async_trait::async_trait]
    pub trait ExternalInput: Send + Sync {
        /// Delivers an extension-originated input to a conversation according
        /// to its [`DeliveryPolicy`](crate::DeliveryPolicy) and
        /// [`WakePolicy`](crate::WakePolicy).
        ///
        /// # Errors
        /// Returns a typed error on invalid input/policy, capacity or pending
        /// queue exhaustion, or shutdown.
        async fn deliver(&self, request: ExternalInputRequest) -> Result<SubmitReceipt, LoopError>;

        /// Removes an unconsumed pending input previously submitted by this
        /// same authenticated extension.
        ///
        /// # Errors
        /// Returns a typed error only if internal coordination state is
        /// unavailable.
        async fn remove_pending(
            &self,
            conversation: ConversationId,
            input: InputId,
        ) -> Result<RemovePendingOutcome, LoopError>;
    }
}
