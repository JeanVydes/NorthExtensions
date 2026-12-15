//! One explicit RAEP adapter. The extension receives no administrative handle.
use norte_core::ToolContext;
use north_agent_loop::LoopError;
use north_runtime::{
    Admission, ExecutionId, SessionId, Store,
    supervisor::{Supervisor, admit_behavior},
};
use raep_ports::{
    InvocationContext, OperationHandler, OperationSpec, RuntimeError, RuntimeFuture, ScopeCheck,
};
use raep_server::OperationRegistry;
use raep_types::{
    CapabilitySet, ContractVersion, ExtensionName, Idempotency, InvocationMode, InvocationOutcome,
    OperationContractId, OperationDescriptor, ResourceKind, ResourceRef, Scope, SideEffect,
    StandardScope,
};
use schemars::generate::SchemaSettings;

use super::identity::{child_keys, digest, intent};
use super::wire_types::{AgentReply, Task};
use std::error::Error;
use tokio_util::sync::CancellationToken;

const NAME: &str = "north.agent.run";

use super::Composition;

struct AgentOperation<S: Store> {
    id: OperationContractId,
    runtime: Supervisor<S>,
    host: Composition,
}

pub(super) fn compose<S: Store + Send + Sync + 'static>(
    runtime: &Supervisor<S>,
    host: Composition,
) -> Result<
    (
        OperationRegistry,
        impl Fn(&ScopeCheck) -> bool + Send + Sync + 'static + use<S>,
    ),
    Box<dyn Error>,
> {
    let id = OperationContractId {
        name: ExtensionName::new(NAME)?,
        version: ContractVersion::new("2.0.0")?,
    };
    let mut registry = OperationRegistry::new(1, 16_384, 16_384);
    let grant = host.grants.invoke.clone();
    registry.register(AgentOperation {
        id: id.clone(),
        runtime: runtime.clone(),
        host,
    })?;
    Ok((registry, move |check: &ScopeCheck| {
        !grant.is_cancelled()
            && check.operation.as_ref() == Some(&id)
            && match (&check.scope, &check.resource) {
                (Scope::Standard(StandardScope::Discover), ResourceRef::Server) => true,
                (Scope::Extension(name), ResourceRef::Session(_)) => name == &id.name,
                _ => false,
            }
    }))
}

impl<S: Store + Send + Sync + 'static> OperationSpec for AgentOperation<S> {
    type Input = Task;
    type Output = AgentReply;

    fn descriptor(&self) -> OperationDescriptor {
        let schema = SchemaSettings::draft2020_12();
        OperationDescriptor {
            id: self.id.clone(),
            title: "Run a bounded agent turn".into(),
            description: None,
            input_schema: schema
                .clone()
                .into_generator()
                .into_root_schema_for::<Task>()
                .into(),
            output_schema: schema
                .for_serialize()
                .into_generator()
                .into_root_schema_for::<AgentReply>()
                .into(),
            scope: Scope::Extension(self.id.name.clone()),
            resources: vec![ResourceKind::Session],
            requires: CapabilitySet::new(),
            side_effect: SideEffect::Mutating,
            mode: InvocationMode::Immediate,
            idempotency: Idempotency::None,
        }
    }
}

impl<S: Store + Send + Sync + 'static> OperationHandler for AgentOperation<S> {
    fn invoke<'a>(
        &'a self,
        context: &'a InvocationContext,
        resource: &'a ResourceRef,
        input: Task,
    ) -> RuntimeFuture<'a, InvocationOutcome<AgentReply>> {
        Box::pin(async move {
            let session = self.authorize(context, resource)?;
            let task = input.task;
            if task.is_empty() || task.len() > 4096 || task.trim().is_empty() {
                return Err(RuntimeError::InvalidIdentifier);
            }
            let reply = self.run(context, session, task).await?;
            Ok(InvocationOutcome::Returned(reply))
        })
    }
}

impl<S: Store + Send + Sync + 'static> AgentOperation<S> {
    fn authorize(
        &self,
        context: &InvocationContext,
        resource: &ResourceRef,
    ) -> Result<SessionId, RuntimeError> {
        let ResourceRef::Session(session) = resource else {
            return Err(RuntimeError::NotFound);
        };
        if context.principal().tenant.is_some()
            || context.principal().subject.as_str() != self.host.owner.principal().as_str()
            || self.host.grants.invoke.is_cancelled()
        {
            return Err(RuntimeError::Denied {
                reason: "agent capability not granted".into(),
            });
        }
        SessionId::new(session.as_str()).map_err(|_| RuntimeError::InvalidIdentifier)
    }

    async fn run(
        &self,
        ctx: &InvocationContext,
        session: SessionId,
        task: String,
    ) -> Result<AgentReply, RuntimeError> {
        let parent_key = digest(&[
            b"north-ext/turn-key/v1",
            ctx.principal().subject.as_str().as_bytes(),
            session.as_str().as_bytes(),
            ctx.invocation().as_str().as_bytes(),
        ]);
        let instructions = self.host.instructions.clone();
        let request = intent(
            session.clone(),
            &parent_key,
            digest(&[
                b"north-ext/turn-fingerprint/v2",
                instructions
                    .as_ref()
                    .map_or("", north_agent_loop::Instructions::as_str)
                    .as_bytes(),
                ctx.fingerprint().as_bytes(),
            ]),
        )
        .map_err(|_| RuntimeError::InvalidIdentifier)?;
        let request = self
            .host
            .binding
            .commitment(&request)
            .map_err(|_| RuntimeError::InvalidIdentifier)?;
        let budget = self.host.budget;
        let mut child = child_keys(parent_key, session.clone(), budget.inferences());
        let sdk_session = session.as_str().parse::<norte_core::SessionId>().ok();
        let binding = self.host.binding.clone();
        let continuity = self.host.continuity.clone();
        let tools = self.host.tools.clone();
        let revoked = self.host.grants.inference.clone();
        let (receipt, output) = admit_behavior(
            &self.runtime,
            &self.host.owner,
            request,
            move |_, stopped, scope| {
                let model = binding.reference().clone();
                let mut inference = scope.inference(revoked, move |generation| {
                    Ok((child(generation)?, binding.clone()))
                });
                let cancellation = CancellationToken::new();
                let guard = cancellation.clone().drop_guard();
                let context = ToolContext::new().with_cancellation(cancellation.clone());
                let context = match sdk_session {
                    Some(id) => context.with_session(id),
                    None => context,
                };
                let (registry, disclose) = tools.bind(context.cancellation())?;
                Ok::<_, norte_core::Error>(async move {
                    let _guard = guard;
                    tokio::select! {
                        biased;
                        () = stopped => {
                            cancellation.cancel();
                            Err(LoopError::Cancelled)
                        }
                        result = north_agent_loop::run(
                            (&task, instructions.as_ref()),
                            &model,
                            continuity.as_ref(),
                            &mut inference,
                            (&registry, disclose),
                            &context,
                            budget,
                        ) => result,
                    }
                })
            },
        )
        .await
        .map_err(|error| failure(&format!("behavior admission: {error}")))?;
        let (Admission::Fresh(id), Some(output)) = (receipt, output) else {
            return Err(RuntimeError::OutcomeUnknown {
                message: "no fresh result channel".into(),
            });
        };
        let answer = output
            .await
            .map_err(|_| RuntimeError::OutcomeUnknown {
                message: "no result was delivered".into(),
            })?
            .map_err(|error| match error {
                LoopError::Inference(error) => failure(&format!("supervised inference: {error}")),
                other => failure(&other.to_string()),
            })?;
        if self.host.grants.invoke.is_cancelled() {
            return Err(RuntimeError::Denied {
                reason: "result disclosure no longer granted".into(),
            });
        }
        wire_reply(&id, answer)
    }
}

fn wire_reply(
    id: &ExecutionId,
    answer: north_agent_loop::Answer,
) -> Result<AgentReply, RuntimeError> {
    Ok(AgentReply {
        text: answer.text,
        parent_execution_id: wire_execution_id(id)?,
        child_execution_ids: answer
            .children
            .iter()
            .map(wire_execution_id)
            .collect::<Result<_, _>>()?,
        tool_calls: answer.tool_calls,
    })
}

fn wire_execution_id(id: &ExecutionId) -> Result<raep_types::ExecutionId, RuntimeError> {
    raep_types::ExecutionId::new(id.as_str()).map_err(|_| RuntimeError::InvalidIdentifier)
}

fn failure(message: &str) -> RuntimeError {
    eprintln!("north-agent-host: {message}");
    RuntimeError::Failed {
        message: message.to_owned(),
        retryable: false,
    }
}

#[test]
fn execution_id_crosses_the_wire_only_after_raep_validation() -> Result<(), Box<dyn Error>> {
    let local = ExecutionId::new("execution")?;
    assert_eq!(wire_execution_id(&local)?.as_str(), local.as_str());
    let local_only = ExecutionId::new("x".repeat(129))?;
    assert!(matches!(
        wire_execution_id(&local_only),
        Err(RuntimeError::InvalidIdentifier)
    ));
    Ok(())
}
