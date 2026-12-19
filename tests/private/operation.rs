use super::wire_execution_id;
use north_runtime::ExecutionId;
use raep_ports::RuntimeError;
use std::error::Error;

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
