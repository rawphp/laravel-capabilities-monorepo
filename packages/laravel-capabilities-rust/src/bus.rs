//! The bus: the one pipeline every entry point runs.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::capability::{Actor, Capability, Invocation, internal};
use crate::error::{ErrorCode, Failure, RUN_INTERNAL_MESSAGE, STORED_INTERNAL_MESSAGE, Violation};
use crate::idempotency::{
    Claim, IdempotencyIdentity, IdempotencyRow, IdempotencyStore, StoredOutcome,
};
use crate::job::{BusInvoker, CapabilityJob, JobInvoker, JobQueue, not_configured};
use crate::registry::Registry;
use crate::sql::UserLoader;
use crate::surface::Caller;

/// The body field that may carry the idempotency key when no explicit key is given.
const BODY_KEY: &str = "idempotency_key";

/// What a successful invocation returns.
#[derive(Debug, Clone, PartialEq)]
pub struct Invoked {
    pub data: Value,
    /// The data is a stored outcome replayed for a repeated key; `run` was not called.
    pub idempotent_replay: bool,
}

/// Invokes capabilities by name or by type, or queues a call with [`CapabilityBus::dispatch`].
/// Cheap to clone; clones share the registry, the store and the job queue.
pub struct CapabilityBus<U> {
    registry: Arc<Registry<U>>,
    store: Arc<dyn IdempotencyStore>,
    jobs: Option<Arc<dyn JobQueue>>,
}

impl<U> Clone for CapabilityBus<U> {
    fn clone(&self) -> Self {
        Self {
            registry: self.registry.clone(),
            store: self.store.clone(),
            jobs: self.jobs.clone(),
        }
    }
}

impl<U: Actor> CapabilityBus<U> {
    pub fn new(registry: Registry<U>, store: Arc<dyn IdempotencyStore>) -> Self {
        Self {
            registry: Arc::new(registry),
            store,
            jobs: None,
        }
    }

    /// Queue [`dispatch`](Self::dispatch)ed calls on `jobs`. The provider passes the app's
    /// default queue when it has [`sql`](crate::CapabilitiesServiceProvider::sql).
    pub fn with_jobs(mut self, jobs: Arc<dyn JobQueue>) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// The invoker a [`CapabilityJob`] runs through: this bus, with users found by `users`.
    pub fn job_invoker(&self, users: Arc<dyn UserLoader<U>>) -> Arc<dyn JobInvoker> {
        Arc::new(BusInvoker {
            bus: self.clone(),
            users,
        })
    }

    pub fn registry(&self) -> &Registry<U> {
        &self.registry
    }

    /// Queue a call of `name` as `user`, to run later as [`Caller::Job`]. Returns the key every
    /// attempt reuses, picked as [`invoke_value`](Self::invoke_value) picks it:
    /// `idempotency_key` when non-empty, else a string `idempotency_key` field of the input,
    /// else a new one for a mutating capability, else none. The field is removed from the
    /// queued input either way.
    ///
    /// The job stores `user.actor_id()` and, when it runs, loads the user with the provider's
    /// `UserLoader` by that id, so the two must agree (see [`JobError::UserMismatch`]).
    ///
    /// Only the name and the key are checked here. `authorize`, the surface check and input
    /// validation run when the job does, so a permission revoked in between denies it.
    ///
    /// # Errors
    ///
    /// `not_found` for an unknown name, `validation_failed` for a bad key, `not_configured`
    /// without a job queue, and `internal` (retryable) when the queue refuses the job. A refused
    /// job's error carries the key it would have run with: dispatch again with that key, so the
    /// call cannot run twice if the refused push reached the queue after all.
    ///
    /// [`JobError::UserMismatch`]: crate::JobError::UserMismatch
    pub async fn dispatch(
        &self,
        name: &str,
        user: &U,
        mut input: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Option<String>, DispatchError> {
        let Some(entry) = self.registry.get(name) else {
            return Err(unknown(name).into());
        };
        let Some(jobs) = &self.jobs else {
            return Err(not_configured().into());
        };
        let key = match resolve_key(&mut input, idempotency_key)? {
            Some(key) => Some(key),
            None if entry.mutates() => Some(
                uuid::Builder::from_random_bytes(rand::random())
                    .into_uuid()
                    .to_string(),
            ),
            None => None,
        };
        let job = CapabilityJob::new(name, user.actor_id(), input);
        let job = match &key {
            Some(key) => job.with_key(key),
            None => job,
        };
        match jobs.push(job).await {
            Ok(()) => Ok(key),
            Err(error) => Err(DispatchError {
                failure: internal(error).with_retryable(true),
                idempotency_key: key,
            }),
        }
    }

    /// Invoke `C` with typed input. The input is serialized and runs the same pipeline as
    /// [`CapabilityBus::invoke_value`], schema validation included.
    pub async fn invoke<C: Capability<U>>(
        &self,
        user: Arc<U>,
        caller: Caller,
        input: &C::Input,
        idempotency_key: Option<&str>,
    ) -> Result<Invoked, Failure> {
        let input = serde_json::to_value(input).map_err(internal)?;
        self.invoke_value(C::NAME, user, caller, input, idempotency_key)
            .await
    }

    /// Invoke a capability by name. `idempotency_key` wins when non-empty; otherwise a string
    /// `idempotency_key` field of the input is the key. That field is always removed before
    /// validation.
    pub async fn invoke_value(
        &self,
        name: &str,
        user: Arc<U>,
        caller: Caller,
        input: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Invoked, Failure> {
        self.invoke_settling(name, user, caller, input, idempotency_key)
            .await
            .map_err(InvokeError::into_failure)
    }

    /// [`invoke_value`](Self::invoke_value), whose failure also says whether it is held under
    /// the idempotency key.
    pub(crate) async fn invoke_settling(
        &self,
        name: &str,
        user: Arc<U>,
        caller: Caller,
        mut input: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Invoked, InvokeError> {
        use InvokeError::{Stored, Unstored};

        let Some(entry) = self.registry.get(name) else {
            return Err(Unstored(unknown(name)));
        };
        let actor_type = user.actor_type().to_string();
        let actor_id = user.actor_id();
        let cx = Invocation::new(user, caller, entry.name());
        if !entry.effective_surfaces().allows(caller) {
            return denied(
                &cx,
                &actor_type,
                &actor_id,
                Failure::new(
                    ErrorCode::Forbidden,
                    format!("Capability \"{name}\" is not available on the {caller} surface."),
                ),
            )
            .map_err(Unstored);
        }

        let key = resolve_key(&mut input, idempotency_key).map_err(Unstored)?;

        let violations = entry.input_violations(&input);
        if !violations.is_empty() {
            return Err(Unstored(invalid(violations)));
        }

        let prepared = match entry.handler.prepare(&cx, input).await {
            Ok(prepared) => prepared,
            // `prepare` answers `forbidden` only for an `authorize` deny.
            Err(failure) if failure.code == ErrorCode::Forbidden => {
                return denied(&cx, &actor_type, &actor_id, failure).map_err(Unstored);
            }
            Err(failure) => return Err(Unstored(failure)),
        };

        let identity = match key {
            Some(key) if entry.mutates() => {
                let identity = IdempotencyIdentity::new(&actor_type, &actor_id, name, key);
                match self.store.claim(&identity, &prepared.hash).await {
                    Ok(Claim::Claimed) => Some(identity),
                    Ok(Claim::Lost(row)) => {
                        let outcome =
                            replay(row, &prepared.hash, identity.key()).map_err(Unstored)?;
                        audit(&cx, &actor_type, &actor_id, &outcome, true);
                        return outcome
                            .map(|data| Invoked {
                                data,
                                idempotent_replay: true,
                            })
                            .map_err(Stored);
                    }
                    Err(error) => return Err(Unstored(internal(error))),
                }
            }
            _ => None,
        };

        let mut outcome = entry.handler.execute(&cx, prepared.input).await;
        if self.registry.validate_output()
            && let Ok(data) = &outcome
        {
            let violations = entry.output_violations(data);
            if !violations.is_empty() {
                outcome = Err(Failure::new(
                    ErrorCode::OutputInvalid,
                    "The capability returned output that does not match its schema.",
                )
                .with_violations(violations));
            }
        }

        // An `internal` failure from a mutating `run` may have come after it wrote something, so
        // the caller is told to check first. A stored one also needs a new key, since the key
        // replays it and never runs `run` again. A read-only `run` wrote nothing and keeps the
        // plain "Retry later.".
        if entry.mutates()
            && let Err(failure) = &mut outcome
            && failure.code == ErrorCode::Internal
        {
            failure.message = match &identity {
                Some(_) => STORED_INTERNAL_MESSAGE,
                None => RUN_INTERNAL_MESSAGE,
            }
            .to_string();
        }

        // A claimed key holds whatever this call answers.
        let held: fn(Failure) -> InvokeError = match &identity {
            Some(_) => Stored,
            None => Unstored,
        };
        if let Some(identity) = identity {
            let stored = match &outcome {
                Ok(data) => StoredOutcome::Success(data.clone()),
                Err(failure) => StoredOutcome::Failure(failure.clone()),
            };
            let ttl = Duration::from_secs(self.registry.idempotency_ttl_hours() * 3600);
            if let Err(error) = self
                .store
                .complete(&identity, &prepared.hash, &stored, ttl)
                .await
            {
                tracing::error!(
                    target: "capabilities",
                    capability = name,
                    key = identity.key(),
                    error = %error,
                    "could not store the idempotent outcome"
                );
            }
        }

        audit(&cx, &actor_type, &actor_id, &outcome, false);
        outcome
            .map(|data| Invoked {
                data,
                idempotent_replay: false,
            })
            .map_err(held)
    }
}

/// A failed invocation, by whether the failure is held under the call's idempotency key.
pub(crate) enum InvokeError {
    /// Held under the key: the call claimed the key, so its outcome is stored, or it replayed a
    /// stored one. A retry with the same key only replays it.
    Stored(Failure),
    /// Not held under any key. A retry runs the pipeline again.
    Unstored(Failure),
}

impl InvokeError {
    fn into_failure(self) -> Failure {
        match self {
            Self::Stored(failure) | Self::Unstored(failure) => failure,
        }
    }
}

/// Why [`CapabilityBus::dispatch`] queued nothing: the failure, and the key the job would have
/// run with. Only a job the queue refused has a key; pass it to the next `dispatch` so a push
/// that reached the queue after all and its retry share it and run once.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DispatchError {
    pub failure: Failure,
    pub idempotency_key: Option<String>,
}

impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.failure.fmt(f)
    }
}

impl std::error::Error for DispatchError {}

impl From<Failure> for DispatchError {
    fn from(failure: Failure) -> Self {
        Self {
            failure,
            idempotency_key: None,
        }
    }
}

impl From<DispatchError> for Failure {
    fn from(error: DispatchError) -> Self {
        error.failure
    }
}

/// Take the key: the explicit one when non-empty, else a string body field. The body field is
/// removed either way. A key outside `[A-Za-z0-9._:-]{1,128}` is `validation_failed`.
fn resolve_key(input: &mut Value, explicit: Option<&str>) -> Result<Option<String>, Failure> {
    let from_body = input
        .as_object_mut()
        .and_then(|fields| fields.remove(BODY_KEY))
        .and_then(|value| match value {
            Value::String(key) => Some(key),
            _ => None,
        });
    let key = match explicit.filter(|key| !key.is_empty()) {
        Some(key) => Some(key.to_string()),
        None => from_body,
    };
    match key {
        Some(key) if !valid_key(&key) => Err(invalid(vec![bad_key()])),
        key => Ok(key),
    }
}

fn bad_key() -> Violation {
    Violation::new(
        BODY_KEY,
        "The idempotency key must be 1 to 128 characters from A-Z, a-z, 0-9, '.', '_', ':' and '-'.",
    )
}

fn unknown(name: &str) -> Failure {
    Failure::new(
        ErrorCode::NotFound,
        format!("Unknown capability \"{name}\"."),
    )
}

fn valid_key(key: &str) -> bool {
    (1..=128).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn invalid(violations: Vec<Violation>) -> Failure {
    Failure::new(ErrorCode::ValidationFailed, "The given data was invalid.")
        .with_violations(violations)
}

/// The answer for a key another call holds.
fn replay(row: IdempotencyRow, hash: &str, key: &str) -> Result<Result<Value, Failure>, Failure> {
    match row {
        // Never released, replaced or pruned, even after its TTL or a dropped call: a crash after
        // `run` may have committed the mutation (spec, Idempotency "Crash"; RS-010).
        IdempotencyRow::Processing => Err(Failure::new(
            ErrorCode::Conflict,
            format!(
                "The idempotency key \"{key}\" is still processing. Retry later; if the first call crashed, use a new key."
            ),
        )
        .with_retryable(true)),
        IdempotencyRow::Completed {
            request_hash,
            outcome,
        } if request_hash == hash => Ok(match outcome {
            StoredOutcome::Success(data) => Ok(data),
            StoredOutcome::Failure(failure) => Err(failure),
        }),
        IdempotencyRow::Completed { .. } => Err(Failure::new(
            ErrorCode::Conflict,
            format!("The idempotency key \"{key}\" was already used with a different request."),
        )),
    }
}

/// A surface or `authorize` deny: audited, as PHP audits gate and authorize denies.
fn denied<U>(
    cx: &Invocation<U>,
    actor_type: &str,
    actor_id: &str,
    failure: Failure,
) -> Result<Invoked, Failure> {
    let outcome = Err(failure);
    audit(cx, actor_type, actor_id, &outcome, false);
    outcome.map(|data| Invoked {
        data,
        idempotent_replay: false,
    })
}

/// One structured line per invocation that ran `run`, replayed a stored outcome, or was denied
/// on its surface or by `authorize`. Like PHP, other early exits write none: an unknown name,
/// a key, schema or deserialize failure, a failed claim, and a lost claim answered with
/// `conflict`.
fn audit<U>(
    cx: &Invocation<U>,
    actor_type: &str,
    actor_id: &str,
    outcome: &Result<Value, Failure>,
    idempotent_replay: bool,
) {
    let result = match outcome {
        Ok(_) => "success",
        Err(failure) => failure.code.as_str(),
    };
    tracing::info!(
        target: "capabilities::audit",
        capability = cx.capability(),
        caller = cx.caller().as_str(),
        actor_type,
        actor_id,
        result,
        idempotent_replay,
        "capability invoked"
    );
}
