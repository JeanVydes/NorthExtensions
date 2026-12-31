//! Session-agent authority check for RAEP dispatch (`north.session.binding@0.2.0`).

use crate::wire_contract::WireCommand;
use north_agents::AgentRegistry;
use north_operation_api::{
    InvocationView, ResourceRef, RuntimeError, SessionAgentPolicy, SessionBinding,
};

/// Fails closed with `RuntimeError::Denied` when a session carries no agent policy.
pub(super) fn enforce_session_policy(
    policy: Option<SessionAgentPolicy>,
    deny_reason: &'static str,
) -> Result<SessionAgentPolicy, RuntimeError> {
    policy.ok_or_else(|| RuntimeError::Denied {
        reason: deny_reason.to_owned(),
    })
}

/// Looks up the active session agent-selection policy and enforces fail-closed denial.
pub(super) async fn require_session_agent_policy(
    session_binding: &dyn SessionBinding,
    invocation: &InvocationView,
    resource: &ResourceRef,
    deny_reason: &'static str,
) -> Result<SessionAgentPolicy, RuntimeError> {
    let ResourceRef::Session(session) = resource else {
        return Err(RuntimeError::NotFound);
    };
    let policy = session_binding
        .session_agent_policy(invocation.principal(), session)
        .await?;
    enforce_session_policy(policy, deny_reason)
}

pub(super) async fn verify_session_agent(
    invocation: &InvocationView,
    command: &mut WireCommand,
    session_binding: &dyn SessionBinding,
    agents: &dyn AgentRegistry,
) -> Result<(), RuntimeError> {
    let (WireCommand::Run {
        agent: agent_slot, ..
    }
    | WireCommand::Submit {
        agent: agent_slot, ..
    }) = command
    else {
        return Ok(());
    };
    let policy = require_session_agent_policy(
        session_binding,
        invocation,
        invocation.resource(),
        "session does not permit agent execution",
    )
    .await?;
    match policy {
        SessionAgentPolicy::Fixed(bound) => match agent_slot.as_deref() {
            Some(requested) if requested == bound.as_str() => Ok(()),
            Some(_) => Err(RuntimeError::Denied {
                reason: "session agent mismatch".to_owned(),
            }),
            None => {
                *agent_slot = Some(bound);
                Ok(())
            }
        },
        SessionAgentPolicy::WorkspaceAllowList(allowed) => {
            let effective = match agent_slot.as_deref() {
                Some(requested) => requested.to_owned(),
                None => agents
                    .default_agent()
                    .map(|def| def.id.as_str().to_owned())
                    .ok_or_else(|| RuntimeError::Denied {
                        reason: "no explicit default agent configured for workspace session"
                            .to_owned(),
                    })?,
            };
            if !allowed.contains(&effective) {
                return Err(RuntimeError::Denied {
                    reason: format!("agent '{effective}' is not allowed in this workspace session"),
                });
            }
            if agent_slot.is_none() {
                *agent_slot = Some(effective);
            }
            Ok(())
        }
        SessionAgentPolicy::WorkspaceAllAuthorized => {
            if agent_slot.is_none() {
                let default = agents
                    .default_agent()
                    .map(|def| def.id.as_str().to_owned())
                    .ok_or_else(|| RuntimeError::Denied {
                        reason: "no explicit default agent configured; specify agent explicitly"
                            .to_owned(),
                    })?;
                *agent_slot = Some(default);
            }
            Ok(())
        }
    }
}
