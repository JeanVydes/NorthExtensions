//! Shared integration test harness for `north-shell`.

#![expect(
    clippy::disallowed_types,
    reason = "Integration tests construct and inspect JSON tool boundary payloads"
)]

use norte_core::{ToolContext, ToolOutput};
use north_extension_api::{
    CompositionAccess, Extension, ExtensionContext, ExtensionDirectory, ResolveMode,
    ResolvedService, ServiceContract, ServiceId, ServiceOrigin,
};
use north_operation_api::{
    OperationContract, OperationContributor, OperationError, OperationSource,
};
use north_tools::{
    ToolNotificationContract, ToolNotificationSource, ToolProvider, ToolProviderContract,
};
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

pub type R<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct CaptureOps(Mutex<Option<Arc<dyn OperationSource>>>);

impl CaptureOps {
    pub fn source(&self) -> Option<Arc<dyn OperationSource>> {
        self.0.lock().ok().and_then(|g| g.clone())
    }
}

impl OperationContributor for CaptureOps {
    fn contribute(&self, source: Arc<dyn OperationSource>) -> Result<(), OperationError> {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(source);
        }
        Ok(())
    }
}

pub struct TestAccess {
    pub ops: Arc<CaptureOps>,
    pub published: HashMap<ServiceId, Arc<dyn Any + Send + Sync>>,
}

impl TestAccess {
    pub fn new(ops: Arc<CaptureOps>) -> Self {
        Self {
            ops,
            published: HashMap::new(),
        }
    }
}

impl CompositionAccess for TestAccess {
    fn publish(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _version: &str,
        value: Arc<dyn Any + Send + Sync>,
    ) -> Result<(), north_extension_api::CompositionError> {
        self.published.insert(service.clone(), value);
        Ok(())
    }

    fn publish_scoped(
        &mut self,
        _service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _version: &str,
        _factory: north_extension_api::ScopedServiceFactory,
    ) -> Result<(), north_extension_api::CompositionError> {
        Ok(())
    }

    fn resolve(
        &mut self,
        service: &ServiceId,
        _contract_type: TypeId,
        _service_type: TypeId,
        _mode: ResolveMode,
    ) -> Result<Vec<ResolvedService>, north_extension_api::CompositionError> {
        if service.as_str() == OperationContract::ID {
            let erased: Arc<dyn Any + Send + Sync> =
                Arc::new(Arc::clone(&self.ops) as Arc<dyn OperationContributor>);
            return Ok(vec![ResolvedService::new(ServiceOrigin::Host, erased)]);
        }
        Ok(Vec::new())
    }
}

#[allow(
    dead_code,
    reason = "Shared test harness fields are used by separate integration test binaries"
)]
pub struct Harness {
    pub ext: Box<dyn Extension>,
    pub provider: Arc<dyn ToolProvider>,
    pub notifications: Arc<dyn ToolNotificationSource>,
    pub operation: Arc<dyn OperationSource>,
    _dir: tempfile::TempDir,
}

pub fn empty_ops() -> Arc<CaptureOps> {
    Arc::new(CaptureOps(Mutex::new(None)))
}

pub async fn init_shell(config: Option<&str>) -> R<Harness> {
    let dir = tempfile::tempdir()?;
    if let Some(toml) = config {
        std::fs::write(dir.path().join("config.toml"), toml)?;
    }
    let ops = empty_ops();
    let mut access = TestAccess::new(Arc::clone(&ops));
    let ext_dir = ExtensionDirectory::new(dir.path().to_path_buf())?;
    let mut ext = north_shell::extension();
    {
        let mut ctx = ExtensionContext::new(ext_dir, &mut access);
        ext.initialize(&mut ctx).await?;
    }
    let provider = access
        .published
        .get(&ServiceId::from_str(ToolProviderContract::ID)?)
        .and_then(|v| v.downcast_ref::<Arc<dyn ToolProvider>>().cloned())
        .ok_or("missing ToolProvider")?;
    let notifications = access
        .published
        .get(&ServiceId::from_str(ToolNotificationContract::ID)?)
        .and_then(|v| v.downcast_ref::<Arc<dyn ToolNotificationSource>>().cloned())
        .ok_or("missing ToolNotificationSource")?;
    let operation = ops.source().ok_or("missing OperationSource")?;
    Ok(Harness {
        ext,
        provider,
        notifications,
        operation,
        _dir: dir,
    })
}

pub async fn call_tool(
    harness: &Harness,
    name: &str,
    ctx: &ToolContext,
    args: serde_json::Value,
) -> R<ToolOutput> {
    let tools = harness.provider.tools().await?;
    let tool = tools
        .into_iter()
        .find(|t| t.function.spec().is_ok_and(|s| s.name.as_str() == name))
        .ok_or_else(|| format!("missing tool {name}"))?;
    Ok(tool.function.execute(ctx, &args).await?)
}

pub fn job_id_of(output: &ToolOutput) -> R<String> {
    output
        .structured
        .as_ref()
        .and_then(|v| v.get("job_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing job_id".into())
}
