//! Contract identity, serde shape and derived schema of shell wire DTOs.
use north_shell::contract::{
    JOBS_NAME, JOBS_VERSION, JobControl, JobQuery, JobResponse, QUERY_NAME, QUERY_VERSION,
    jobs_input_schema, output_schema, query_input_schema,
};

#[test]
fn shell_contract_identity_and_schema() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!((QUERY_NAME, QUERY_VERSION), ("north.shell.query", "0.1.0"));
    assert_eq!((JOBS_NAME, JOBS_VERSION), ("north.shell.jobs", "0.1.0"));
    let query: JobQuery = serde_json::from_str(r#"{"action":"list","limit":2}"#)?;
    assert!(matches!(query, JobQuery::List { limit: Some(2) }));
    let job_id = north_shell::contract::JobId::generate();
    let control = format!(r#"{{"action":"cancel","job_id":"{job_id}"}}"#);
    let control: JobControl = serde_json::from_str(&control)?;
    assert!(matches!(control, JobControl::Cancel { .. }));
    let response = JobResponse::List { jobs: Vec::new() };
    let text = serde_json::to_string(&response)?;
    assert!(text.contains("\"kind\":\"list\""));
    assert!(serde_json::to_string(&query_input_schema())?.contains("list"));
    assert!(serde_json::to_string(&jobs_input_schema())?.contains("wait_output"));
    assert!(serde_json::to_string(&output_schema())?.contains("projection"));
    Ok(())
}
