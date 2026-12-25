//! Session-agent authority check for RAEP dispatch.

use north_agent_loop_contract::WireCommand;
use north_operation_api::{InvocationView, ResourceRef, RuntimeError, SessionBinding};

pub(super) async fn verify_session_agent(
    invocation: &InvocationView,
    command: &mut WireCommand,
    session_binding: &dyn SessionBinding,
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
    let ResourceRef::Session(session) = invocation.resource() else {
        return Err(RuntimeError::NotFound);
    };
    let bound = session_binding
        .agent_for_session(invocation.principal(), session)
        .await?
        .ok_or_else(|| RuntimeError::Denied {
            reason: "session agent binding missing".to_owned(),
        })?;
    match agent_slot.as_deref() {
        Some(requested) if requested == bound.as_str() => Ok(()),
        Some(_) => Err(RuntimeError::Denied {
            reason: "session agent mismatch".to_owned(),
        }),
        None => {
            // Pin omitted agent to the session-bound agent so default resolution
            // cannot execute a different agent than the one bound to this session.
            *agent_slot = Some(bound);
            Ok(())
        }
    }
}
