//! The `job` surface: a capability call queued with [`CapabilityBus::dispatch`] and run later as
//! [`Caller::Job`], with the idempotency key it was dispatched with.
//!
//! Laravel for Rust jobs are concrete types, so [`CapabilityJob`] cannot name
//! `CapabilityBus<U>`. The provider registers a type-erased [`JobInvoker`], built from the bus
//! and the `UserLoader` given to `CapabilitiesServiceProvider::sql`, and the job resolves it from
//! the container when it runs.

use std::fmt;
use std::sync::Arc;

use laravel::queue::{Attempt, Queueable, job};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::BoxFuture;
use crate::bus::{CapabilityBus, Invoked};
use crate::capability::Actor;
use crate::error::{ErrorCode, Failure, StoreError};
use crate::sql::UserLoader;
use crate::surface::Caller;

/// A capability call on the queue: the capability's name, the id of the user it runs as, its
/// input and the idempotency key every attempt reuses. Fields may be added, so build one with
/// [`CapabilityJob::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Queueable)]
#[non_exhaustive]
pub struct CapabilityJob {
    pub capability: String,
    /// The user's [`Actor::actor_id`], which is also the id the `UserLoader` finds them by.
    pub user_id: String,
    pub input: Value,
    pub idempotency_key: Option<String>,
}

impl CapabilityJob {
    /// A job that calls `capability` as the user with `user_id`, with no idempotency key.
    pub fn new(capability: impl Into<String>, user_id: impl Into<String>, input: Value) -> Self {
        Self {
            capability: capability.into(),
            user_id: user_id.into(),
            input,
            idempotency_key: None,
        }
    }

    /// The job with `key` as the idempotency key every attempt reuses.
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Load the user and invoke the capability as [`Caller::Job`] with the stored key.
    pub async fn execute(self, invoker: &dyn JobInvoker) -> Result<Invoked, JobError> {
        invoker
            .invoke(
                &self.capability,
                &self.user_id,
                self.input,
                self.idempotency_key.as_deref(),
            )
            .await
    }
}

// Three attempts at most: a key left `processing` by a crash answers a retryable `conflict` for
// ever, so the job must stop retrying it. The second attempt waits 10 seconds and the third a
// minute, so a short outage or a key another worker still holds `processing` can clear first.
#[job(name = "capabilities.invoke", tries = 3, backoff = [10.seconds(), 1.minutes()])]
impl CapabilityJob {
    /// A retryable error goes back to the queue, which runs the job again with the same key; any
    /// other error fails the job for good.
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        let Ok(invoker) = laravel::resolve::<dyn JobInvoker>().await else {
            attempt.fail(laravel::Error::msg(not_configured().to_string()));
            return Ok(());
        };
        match self.execute(&*invoker).await {
            Ok(_) => Ok(()),
            Err(error) if error.retryable() => Err(laravel::Error::msg(error.to_string())),
            Err(error) => {
                attempt.fail(laravel::Error::msg(error.to_string()));
                Ok(())
            }
        }
    }

    /// Runs once the job has failed for good: after its last attempt, or at once for an error
    /// that is not retryable.
    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        tracing::error!(
            target: "capabilities",
            capability = %self.capability,
            user_id = %self.user_id,
            key = self.idempotency_key.as_deref().unwrap_or(""),
            error = %error,
            "capability job failed"
        );
        Ok(())
    }
}

/// Why a [`CapabilityJob`] did not succeed. Variants may be added, so a match outside the crate
/// needs a wildcard arm.
#[derive(Debug)]
#[non_exhaustive]
pub enum JobError {
    /// The bus answered a failure.
    Failed(Failure),
    /// The bus answered a retryable failure that is stored under the job's idempotency key, such
    /// as `internal` from a mutating `run`. The key replays it on every attempt and never runs
    /// `run` again, so the job is not retried: check what the call did, then dispatch it again
    /// with a new key.
    Stored(Failure),
    /// No user has the job's user id any more.
    UnknownUser(String),
    /// The user loader found a user under the job's user id whose [`Actor::actor_id`] is
    /// another id. The job stores the dispatching user's `actor_id` and loads by it, so the
    /// `UserLoader` must find users by their `actor_id`.
    UserMismatch { user_id: String, actor_id: String },
    /// The user loader could not read the users.
    Users(StoreError),
}

impl JobError {
    /// Whether the queue should run the job again: a retryable bus failure that a retry would
    /// not just replay, or a user loader that could not read the users.
    pub fn retryable(&self) -> bool {
        match self {
            JobError::Failed(failure) => failure.retryable,
            JobError::Stored(_) | JobError::UnknownUser(_) | JobError::UserMismatch { .. } => false,
            JobError::Users(_) => true,
        }
    }
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobError::Failed(failure) => failure.fmt(f),
            JobError::Stored(failure) => write!(
                f,
                "{failure} (stored under the job's idempotency key, which replays it on every \
                 attempt, so the job is not retried)"
            ),
            JobError::UnknownUser(id) => write!(f, "no user has the id \"{id}\""),
            JobError::UserMismatch { user_id, actor_id } => write!(
                f,
                "the user loader found the user \"{user_id}\" with the actor id \"{actor_id}\"; \
                 it must find users by their actor id"
            ),
            JobError::Users(error) => write!(f, "could not load the job's user: {error}"),
        }
    }
}

impl std::error::Error for JobError {}

/// Where [`CapabilityBus::dispatch`] puts a job. The provider's pushes onto the app's default
/// queue.
pub trait JobQueue: Send + Sync {
    fn push(&self, job: CapabilityJob) -> BoxFuture<'_, Result<(), StoreError>>;
}

/// Invokes a capability by name as the user with an id, from a queued job. The provider builds
/// one from its bus and user loader with [`CapabilityBus::job_invoker`].
pub trait JobInvoker: Send + Sync {
    fn invoke<'a>(
        &'a self,
        capability: &'a str,
        user_id: &'a str,
        input: Value,
        idempotency_key: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Invoked, JobError>>;
}

/// The invoker over a bus and a user loader.
pub(crate) struct BusInvoker<U> {
    pub(crate) bus: CapabilityBus<U>,
    pub(crate) users: Arc<dyn UserLoader<U>>,
}

impl<U: Actor> JobInvoker for BusInvoker<U> {
    fn invoke<'a>(
        &'a self,
        capability: &'a str,
        user_id: &'a str,
        input: Value,
        idempotency_key: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Invoked, JobError>> {
        Box::pin(async move {
            let user = self
                .users
                .find(user_id)
                .await
                .map_err(JobError::Users)?
                .ok_or_else(|| JobError::UnknownUser(user_id.to_string()))?;
            let actor_id = user.actor_id();
            if actor_id != user_id {
                return Err(JobError::UserMismatch {
                    user_id: user_id.to_string(),
                    actor_id,
                });
            }
            let mut settled = false;
            self.bus
                .invoke_settling(
                    capability,
                    user,
                    Caller::Job,
                    input,
                    idempotency_key,
                    &mut settled,
                )
                .await
                .map_err(|failure| match failure.retryable && settled {
                    true => JobError::Stored(failure),
                    false => JobError::Failed(failure),
                })
        })
    }
}

/// The queue that pushes onto the app's default queue.
pub(crate) struct LaravelQueue;

impl JobQueue for LaravelQueue {
    fn push(&self, job: CapabilityJob) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            job.dispatch()
                .await
                .map(|_| ())
                .map_err(|error| StoreError::new(error.to_string()))
        })
    }
}

/// The failure for a job surface that has no queue or invoker: the provider was not given `sql`.
pub(crate) fn not_configured() -> Failure {
    Failure::new(
        ErrorCode::NotConfigured,
        "The job surface needs a user loader: register the provider with \
         `CapabilitiesServiceProvider::sql`.",
    )
}
