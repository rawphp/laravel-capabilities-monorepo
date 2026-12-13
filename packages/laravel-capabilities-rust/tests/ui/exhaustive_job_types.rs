use laravel_capabilities::{CapabilityJob, JobError};
use serde_json::json;

// `JobError` and `CapabilityJob` are `#[non_exhaustive]`: a match outside the crate needs a
// wildcard arm and a job is built with `CapabilityJob::new`, so a new variant or field is not a
// breaking change.
fn label(error: &JobError) -> &'static str {
    match error {
        JobError::Failed(_) => "failed",
        JobError::Stored(_) => "stored",
        JobError::UnknownUser(_) => "unknown user",
        JobError::UserMismatch { .. } => "user mismatch",
        JobError::Users(_) => "users",
    }
}

fn main() {
    let _ = label;
    let _ = CapabilityJob {
        capability: "orders.create".to_string(),
        user_id: "1".to_string(),
        input: json!({}),
        idempotency_key: None,
    };
}
