//! Error and policy conversions for Agent Loop RAEP dispatch.

use crate::{DeliveryPolicy, LoopError, WakePolicy};
use north_agent_loop_contract::{WireDelivery, WireWake};
use north_operation_api::RuntimeError;

pub(super) fn failure(error: LoopError) -> RuntimeError {
    match error {
        LoopError::UnknownAgent
        | LoopError::ConversationNotFound
        | LoopError::ExecutionNotFound => RuntimeError::NotFound,
        LoopError::OutcomeUnknown => RuntimeError::OutcomeUnknown {
            message: "the agent loop outcome is unknown".to_owned(),
        },
        LoopError::Unauthorized => RuntimeError::Denied {
            reason: "unauthorized".to_owned(),
        },
        other => RuntimeError::Failed {
            message: other.to_string(),
            retryable: false,
        },
    }
}

impl From<WireDelivery> for DeliveryPolicy {
    fn from(value: WireDelivery) -> Self {
        match value {
            WireDelivery::Submit => Self::Submit,
            WireDelivery::Steer => Self::Steer,
            WireDelivery::Enqueue => Self::Enqueue,
            WireDelivery::Interrupt => Self::Interrupt,
        }
    }
}

impl From<WireWake> for WakePolicy {
    fn from(value: WireWake) -> Self {
        match value {
            WireWake::None => Self::None,
            WireWake::WakeIfIdle => Self::WakeIfIdle,
        }
    }
}
