//! Public composition regressions for the provider-neutral agent host.
use norte_core::{ModelId, ModelRef, ProviderId};
use norte_testing::{ScriptedModel, StrictContinuity};
use north_agent_host::{Grants, Settings};
use north_agent_loop::{Budget, Instructions};
use north_runtime::{
    Owner, PrincipalId, ScopeId,
    supervisor::{BoundModel, Supervisor},
};
use north_store_memory::Memory;
use raep_ports::ScopeCheck;
use raep_types::{
    ContractVersion, ExtensionName, OperationContractId, ResourceRef, Scope, StandardScope,
};
use std::{num::NonZeroUsize, sync::Arc};
use tokio_util::sync::CancellationToken;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn owner() -> Check<Owner> {
    Ok(Owner::new(
        PrincipalId::new("north-agent-test")?,
        ScopeId::new("test")?,
    ))
}

#[tokio::test]
async fn authorized_binding_is_the_only_model_and_continuity_source() -> Check {
    let owner = owner()?;
    let stop = CancellationToken::new();
    let (runtime, worker) = Supervisor::start(
        Memory::new(),
        &owner,
        NonZeroUsize::MIN,
        NonZeroUsize::MIN,
        stop.clone(),
    )
    .await?;
    let model_ref = ModelRef::new(
        ProviderId::new("provider-neutral")?,
        ModelId::new("authorized")?,
    );
    let continuity = Arc::new(StrictContinuity::new(model_ref.clone()));
    let model = ScriptedModel::new(model_ref.clone()).with_continuity(continuity.clone());
    let binding = BoundModel::new(Arc::new(model), [7; 32]);
    let grants = Grants::default();
    let settings = Settings {
        owner: owner.clone(),
        grants: grants.clone(),
        budget: Budget::new(2, 1, None).ok_or("invalid budget")?,
        instructions: Instructions::new("Do not change the authorized model.".into()),
        read_root: None,
        calculator: None,
    };
    let (registry, permits) = north_agent_host::compose(&runtime, binding.clone(), settings)?;
    assert!(registry.descriptors().next().is_some());
    assert_eq!(binding.reference(), &model_ref);
    assert!(std::ptr::eq(binding.continuity(), continuity.as_ref(),));
    let id = OperationContractId {
        name: ExtensionName::new("north.agent.run")?,
        version: ContractVersion::new("2.0.0")?,
    };
    assert!(permits(&ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(id.clone()),
    }));
    grants.revoke_invocation();
    assert!(!permits(&ScopeCheck {
        scope: Scope::Standard(StandardScope::Discover),
        resource: ResourceRef::Server,
        operation: Some(id),
    }));
    stop.cancel();
    let _ = worker.await?;
    Ok(())
}

#[test]
fn revocations_keep_each_grant_independent() {
    let host = Grants::default();
    let delivered = host.clone();

    host.revoke_calculator();
    assert!(!delivered.invocation_is_cancelled());
    assert!(!delivered.inference_is_cancelled());

    host.revoke_invocation();
    assert!(delivered.invocation_is_cancelled());
    assert!(!delivered.inference_is_cancelled());

    host.revoke_inference();
    assert!(delivered.inference_is_cancelled());
}
