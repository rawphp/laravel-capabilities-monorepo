//! RS-020 without an app: `CapabilityBus::dispatch` queues a `CapabilityJob` through the bus's
//! job queue, and the job, run against the invoker the provider registers, invokes the bus as
//! `Caller::Job` with the key it was dispatched with.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::fake_db::FakeUsers;
use common::log::Log;
use common::{CountOutput, NameInput, Probe, RefHttpOnly, User, create_body, harness_with};
use laravel_capabilities::prelude::*;
use laravel_capabilities::sql::UserLoader;
use laravel_capabilities::{
    BoxFuture, CapabilityBus, CapabilityJob, Claim, ErrorCode, IdempotencyIdentity,
    IdempotencyStore, JobError, JobInvoker, JobQueue, RegistryBuilder, RegistryConfig, StoreError,
    StoredOutcome,
};
use serde_json::{Value, json};

/// Records each `authorize` call's caller.
#[derive(Default)]
struct Seen {
    callers: Mutex<Vec<Caller>>,
}

impl Seen {
    fn callers(&self) -> Vec<Caller> {
        self.callers.lock().unwrap().clone()
    }
}

/// Mutating, on every surface: counts its runs and records who authorized it.
struct JobCount(Arc<Probe>, Arc<Seen>);

impl Capability<User> for JobCount {
    const NAME: &'static str = "job-count";
    const DESCRIPTION: &'static str = "Mutating. Every surface.";
    type Input = NameInput;
    type Output = CountOutput;

    async fn authorize(&self, cx: &Invocation<User>, _input: &NameInput) -> Decision {
        self.1.callers.lock().unwrap().push(cx.caller());
        (!self.0.denies(Self::NAME)).into()
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

/// Read-only, on every surface.
struct JobEcho(Arc<Probe>);

impl Capability<User> for JobEcho {
    const NAME: &'static str = "job-echo";
    const DESCRIPTION: &'static str = "Read-only. Every surface.";
    type Input = NameInput;
    type Output = CountOutput;

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

/// Mutating, on every surface: `run` fails with `internal`, which is retryable.
struct JobBroken(Arc<Probe>);

impl Capability<User> for JobBroken {
    const NAME: &'static str = "job-broken";
    const DESCRIPTION: &'static str = "Mutating. run fails with internal.";
    type Input = NameInput;
    type Output = CountOutput;

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        self.0.bump(Self::NAME);
        Err(DomainError::internal("the ledger is down"))
    }
}

/// Mutating, on every surface: `run` fails with `domain_error`, which is not retryable.
struct JobRefused(Arc<Probe>);

impl Capability<User> for JobRefused {
    const NAME: &'static str = "job-refused";
    const DESCRIPTION: &'static str = "Mutating. run fails with domain_error.";
    type Input = NameInput;
    type Output = CountOutput;

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        self.0.bump(Self::NAME);
        Err(DomainError::new("The order is closed."))
    }
}

/// Read-only, on every surface: `run` fails with `internal`, which is retryable.
struct JobFlaky(Arc<Probe>);

impl Capability<User> for JobFlaky {
    const NAME: &'static str = "job-flaky";
    const DESCRIPTION: &'static str = "Read-only. run fails with internal.";
    type Input = NameInput;
    type Output = CountOutput;

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        self.0.bump(Self::NAME);
        Err(DomainError::internal("the cache is down"))
    }
}

/// The queue `dispatch` pushes to: keeps every job, or refuses the next few.
#[derive(Default)]
struct Queue {
    jobs: Mutex<Vec<CapabilityJob>>,
    refusals: Mutex<usize>,
}

impl Queue {
    fn refusing() -> Arc<Self> {
        let queue = Self::default();
        queue.refuse_next(usize::MAX);
        Arc::new(queue)
    }

    fn refuse_next(&self, pushes: usize) {
        *self.refusals.lock().unwrap() = pushes;
    }

    fn jobs(&self) -> Vec<CapabilityJob> {
        self.jobs.lock().unwrap().clone()
    }

    fn only(&self) -> CapabilityJob {
        let jobs = self.jobs();
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        jobs[0].clone()
    }
}

impl JobQueue for Queue {
    fn push(&self, job: CapabilityJob) -> BoxFuture<'_, Result<(), StoreError>> {
        let mut refusals = self.refusals.lock().unwrap();
        let pushed = if *refusals > 0 {
            *refusals -= 1;
            Err(StoreError::new("the jobs table is gone"))
        } else {
            self.jobs.lock().unwrap().push(job);
            Ok(())
        };
        Box::pin(async move { pushed })
    }
}

struct Setup {
    bus: CapabilityBus<User>,
    probe: Arc<Probe>,
    seen: Arc<Seen>,
    queue: Arc<Queue>,
    store: Arc<laravel_capabilities::InMemoryIdempotencyStore>,
    users: Arc<FakeUsers>,
    invoker: Arc<dyn JobInvoker>,
}

/// A bus on every surface with a job queue, and the invoker on it that finds users 1 and 2.
fn setup() -> Setup {
    setup_with(&RegistryConfig::default())
}

fn setup_with(config: &RegistryConfig) -> Setup {
    // Install the recorder first: an event written before it is lost, and `tracing` caches its
    // callsite as disabled.
    Log::all();
    let probe = Arc::new(Probe::default());
    let seen = Arc::new(Seen::default());
    let builder = RegistryBuilder::new()
        .add(JobCount(probe.clone(), seen.clone()))
        .add(JobEcho(probe.clone()))
        .add(JobBroken(probe.clone()))
        .add(JobFlaky(probe.clone()))
        .add(RefHttpOnly(probe.clone()))
        .add(JobRefused(probe.clone()));
    let h = harness_with(builder, config, probe.clone());
    let queue = Arc::new(Queue::default());
    let bus = h.bus.with_jobs(queue.clone());
    let users = FakeUsers::with(&[1, 2]);
    let invoker = bus.job_invoker(users.clone() as Arc<dyn UserLoader<User>>);
    Setup {
        bus,
        probe,
        seen,
        queue,
        store: h.store,
        users,
        invoker,
    }
}

fn name() -> Value {
    json!({ "name": "Ada" })
}

fn job(capability: &str, user_id: &str, key: Option<&str>) -> CapabilityJob {
    let queued = CapabilityJob::new(capability, user_id, name());
    match key {
        Some(key) => queued.with_key(key),
        None => queued,
    }
}

fn failure(error: JobError) -> laravel_capabilities::Failure {
    match error {
        JobError::Failed(failure) => failure,
        other => panic!("expected a bus failure, got {other:?}"),
    }
}

#[tokio::test]
async fn dispatch_queues_the_job_and_running_it_invokes_the_bus_as_job() {
    let s = setup();
    let key = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), Some("order-1"))
        .await
        .unwrap();
    assert_eq!(key.as_deref(), Some("order-1"));
    let queued = s.queue.only();
    assert_eq!(queued.capability, "job-count");
    assert_eq!(queued.user_id, "1");
    assert_eq!(queued.input, name());
    assert_eq!(queued.idempotency_key.as_deref(), Some("order-1"));
    assert_eq!(s.probe.runs("job-count"), 0, "dispatch does not run it");

    queued.execute(&*s.invoker).await.unwrap();
    assert_eq!(s.probe.runs("job-count"), 1);
    assert_eq!(s.seen.callers(), [Caller::Job]);
    assert_eq!(s.users.lookups(), ["1"]);
    let audit = Log::audits().pop().expect("an audit line");
    assert_eq!(audit.str_field("caller"), Some("job"));
    assert_eq!(audit.str_field("capability"), Some("job-count"));
    assert_eq!(audit.str_field("actor_id"), Some("1"));
    assert_eq!(audit.str_field("result"), Some("success"));
}

#[tokio::test]
async fn dispatch_does_not_authorize_and_the_run_does() {
    let s = setup();
    s.bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap();
    assert!(s.seen.callers().is_empty(), "dispatch never authorizes");

    // The permission is revoked between dispatch and run.
    s.probe.deny("job-count");
    let error = s.queue.only().execute(&*s.invoker).await.unwrap_err();
    assert!(!error.retryable(), "{error:?}");
    let failure = failure(error);
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(s.seen.callers(), [Caller::Job]);
    assert_eq!(s.probe.runs("job-count"), 0);
    assert_eq!(
        Log::audit_results().last().map(String::as_str),
        Some("forbidden")
    );
}

#[tokio::test]
async fn dispatch_queues_a_capability_its_user_may_not_run_yet() {
    let s = setup();
    s.probe.deny("job-count");
    assert!(
        s.bus
            .dispatch("job-count", &User { id: 1 }, name(), None)
            .await
            .is_ok()
    );
    assert_eq!(s.queue.jobs().len(), 1);
}

#[tokio::test]
async fn dispatch_generates_a_key_for_a_mutating_capability_and_the_job_keeps_it() {
    let s = setup();
    let key = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap()
        .expect("a generated key");
    assert!(Uuid::parse_str(&key).is_ok(), "{key}");
    assert_eq!(
        s.queue.only().idempotency_key.as_deref(),
        Some(key.as_str())
    );

    s.bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap();
    let jobs = s.queue.jobs();
    assert_ne!(
        jobs[0].idempotency_key, jobs[1].idempotency_key,
        "each dispatch gets its own key"
    );
}

#[tokio::test]
async fn dispatch_treats_an_empty_key_as_none() {
    let s = setup();
    let key = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), Some(""))
        .await
        .unwrap()
        .expect("a generated key");
    assert!(Uuid::parse_str(&key).is_ok(), "{key}");
}

#[tokio::test]
async fn dispatch_generates_no_key_for_a_read_only_capability() {
    let s = setup();
    let key = s
        .bus
        .dispatch("job-echo", &User { id: 2 }, name(), None)
        .await
        .unwrap();
    assert_eq!(key, None);
    assert_eq!(s.queue.only().idempotency_key, None);
    s.queue.only().execute(&*s.invoker).await.unwrap();
    assert_eq!(s.probe.runs("job-echo"), 1);
}

#[tokio::test]
async fn dispatch_rejects_a_bad_key_and_queues_nothing() {
    let s = setup();
    let failure = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), Some("no spaces"))
        .await
        .unwrap_err()
        .failure;
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(failure.violations[0].field, "idempotency_key");
    assert!(s.queue.jobs().is_empty());
}

#[tokio::test]
async fn dispatch_of_an_unknown_capability_is_not_found_and_queues_nothing() {
    let s = setup();
    let failure = s
        .bus
        .dispatch("nope", &User { id: 1 }, name(), None)
        .await
        .unwrap_err()
        .failure;
    assert_eq!(failure.code, ErrorCode::NotFound);
    assert!(s.queue.jobs().is_empty());
}

#[tokio::test]
async fn dispatch_without_a_job_queue_is_not_configured() {
    let probe = Arc::new(Probe::default());
    let seen = Arc::new(Seen::default());
    let h = harness_with(
        RegistryBuilder::new().add(JobCount(probe.clone(), seen)),
        &RegistryConfig::default(),
        probe,
    );
    let failure = h
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap_err()
        .failure;
    assert_eq!(failure.code, ErrorCode::NotConfigured);
    assert!(!failure.retryable);
    assert!(
        failure.message.contains("CapabilitiesServiceProvider::sql"),
        "{}",
        failure.message
    );
}

#[tokio::test]
async fn dispatch_answers_internal_when_the_queue_refuses_the_job() {
    let probe = Arc::new(Probe::default());
    let seen = Arc::new(Seen::default());
    let h = harness_with(
        RegistryBuilder::new().add(JobCount(probe.clone(), seen)),
        &RegistryConfig::default(),
        probe,
    );
    let bus = h.bus.with_jobs(Queue::refusing());
    let error = bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap_err();
    assert_eq!(error.failure.code, ErrorCode::Internal);
    assert!(error.failure.retryable);
    assert!(error.to_string().contains("internal"), "{error}");
    let failure: laravel_capabilities::Failure = error.into();
    assert_eq!(failure.code, ErrorCode::Internal);
}

#[tokio::test]
async fn a_refused_dispatch_returns_its_key_and_a_retry_with_it_queues_the_same_key() {
    let s = setup();
    s.queue.refuse_next(1);
    let error = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap_err();
    assert!(error.failure.retryable);
    let key = error.idempotency_key.expect("the generated key comes back");
    assert!(Uuid::parse_str(&key).is_ok(), "{key}");
    assert!(s.queue.jobs().is_empty());

    let retried = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), Some(&key))
        .await
        .unwrap();
    assert_eq!(retried.as_deref(), Some(key.as_str()));
    assert_eq!(
        s.queue.only().idempotency_key.as_deref(),
        Some(key.as_str())
    );
}

#[tokio::test]
async fn a_refused_dispatch_returns_the_key_it_was_given_or_none_for_read_only() {
    let s = setup();
    s.queue.refuse_next(2);
    let given = s
        .bus
        .dispatch("job-count", &User { id: 1 }, name(), Some("order-9"))
        .await
        .unwrap_err();
    assert_eq!(given.idempotency_key.as_deref(), Some("order-9"));
    let read_only = s
        .bus
        .dispatch("job-echo", &User { id: 1 }, name(), None)
        .await
        .unwrap_err();
    assert_eq!(read_only.idempotency_key, None);
}

#[tokio::test]
async fn dispatch_failures_before_the_push_return_no_key() {
    let s = setup();
    for error in [
        s.bus
            .dispatch("nope", &User { id: 1 }, name(), Some("order-1"))
            .await
            .unwrap_err(),
        s.bus
            .dispatch("job-count", &User { id: 1 }, name(), Some("no spaces"))
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.idempotency_key, None, "{error:?}");
    }
}

#[tokio::test]
async fn dispatch_takes_the_key_from_the_input_and_queues_the_input_without_it() {
    let s = setup();
    let key = s
        .bus
        .dispatch(
            "job-count",
            &User { id: 1 },
            json!({ "name": "Ada", "idempotency_key": "order-7" }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(key.as_deref(), Some("order-7"));
    let queued = s.queue.only();
    assert_eq!(queued.idempotency_key.as_deref(), Some("order-7"));
    assert_eq!(queued.input, name(), "the key leaves the stored input");
}

#[tokio::test]
async fn two_dispatches_with_the_same_input_key_run_the_capability_once() {
    let s = setup();
    for _ in 0..2 {
        s.bus
            .dispatch(
                "job-count",
                &User { id: 1 },
                json!({ "name": "Ada", "idempotency_key": "order-8" }),
                None,
            )
            .await
            .unwrap();
    }
    let jobs = s.queue.jobs();
    assert_eq!(jobs.len(), 2);
    let first = jobs[0].clone().execute(&*s.invoker).await.unwrap();
    let second = jobs[1].clone().execute(&*s.invoker).await.unwrap();
    assert!(!first.idempotent_replay);
    assert!(second.idempotent_replay);
    assert_eq!(s.probe.runs("job-count"), 1);
}

#[tokio::test]
async fn dispatch_prefers_the_explicit_key_and_still_drops_the_input_key() {
    let s = setup();
    let key = s
        .bus
        .dispatch(
            "job-count",
            &User { id: 1 },
            json!({ "name": "Ada", "idempotency_key": "from-body" }),
            Some("explicit"),
        )
        .await
        .unwrap();
    assert_eq!(key.as_deref(), Some("explicit"));
    assert_eq!(s.queue.only().input, name());
}

#[tokio::test]
async fn dispatch_rejects_a_bad_or_empty_input_key_and_queues_nothing() {
    let s = setup();
    for bad in ["no spaces", ""] {
        let failure = s
            .bus
            .dispatch(
                "job-count",
                &User { id: 1 },
                json!({ "name": "Ada", "idempotency_key": bad }),
                None,
            )
            .await
            .unwrap_err()
            .failure;
        assert_eq!(failure.code, ErrorCode::ValidationFailed, "{bad:?}");
        assert_eq!(failure.violations[0].field, "idempotency_key");
    }
    assert!(s.queue.jobs().is_empty());
}

#[tokio::test]
async fn a_retried_job_keeps_its_key_and_runs_the_capability_once() {
    let s = setup();
    s.bus
        .dispatch("job-count", &User { id: 1 }, name(), None)
        .await
        .unwrap();
    let queued = s.queue.only();
    queued.clone().execute(&*s.invoker).await.unwrap();
    queued.execute(&*s.invoker).await.unwrap();
    assert_eq!(s.probe.runs("job-count"), 1);
    let audits = Log::audits();
    let replay = audits.last().expect("an audit line");
    assert_eq!(replay.str_field("caller"), Some("job"));
    assert!(
        replay.text.contains("idempotent_replay=true"),
        "{}",
        replay.text
    );
}

#[tokio::test]
async fn a_job_for_a_user_who_no_longer_exists_fails_without_retry() {
    let s = setup();
    let error = job("job-count", "99", Some("k-1"))
        .execute(&*s.invoker)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, JobError::UnknownUser(id) if id == "99"),
        "{error:?}"
    );
    assert!(!error.retryable());
    assert!(error.to_string().contains("99"), "{error}");
    assert_eq!(s.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_job_whose_user_has_another_actor_id_fails_without_retry() {
    let s = setup();
    // The loader finds user 1 under another id: the audit line and the idempotency key would
    // name actor "1", not the id the job stored.
    s.users.alias("legacy-1", 1);
    let error = job("job-count", "legacy-1", Some("k-alias"))
        .execute(&*s.invoker)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, JobError::UserMismatch { user_id, actor_id }
            if user_id == "legacy-1" && actor_id == "1"),
        "{error:?}"
    );
    assert!(!error.retryable());
    let text = error.to_string();
    assert!(
        text.contains("\"legacy-1\"") && text.contains("\"1\""),
        "{text}"
    );
    assert_eq!(s.probe.total_runs(), 0);
    assert!(s.seen.callers().is_empty(), "it never reaches authorize");
}

#[tokio::test]
async fn a_job_whose_user_loader_fails_retries() {
    let s = setup();
    s.users.fail();
    let error = job("job-count", "1", Some("k-1"))
        .execute(&*s.invoker)
        .await
        .unwrap_err();
    assert!(matches!(error, JobError::Users(_)), "{error:?}");
    assert!(error.retryable());
    assert!(
        error.to_string().contains("the users table is gone"),
        "{error}"
    );
    assert_eq!(s.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_job_on_a_capability_narrowed_to_exclude_job_is_forbidden() {
    let s = setup();
    s.bus
        .dispatch(
            "ref-http-only",
            &User { id: 1 },
            json!({ "name": "x" }),
            None,
        )
        .await
        .unwrap();
    let error = s.queue.only().execute(&*s.invoker).await.unwrap_err();
    assert!(!error.retryable());
    let failure = failure(error);
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert!(
        failure.message.contains("job surface"),
        "{}",
        failure.message
    );
    assert_eq!(s.probe.runs("ref-http-only"), 0);
}

#[tokio::test]
async fn a_job_with_the_job_surface_turned_off_globally_is_forbidden() {
    let s = setup_with(&RegistryConfig {
        surfaces: vec!["http".into(), "cli".into()],
        ..RegistryConfig::default()
    });
    let error = job("job-count", "1", Some("k-1"))
        .execute(&*s.invoker)
        .await
        .unwrap_err();
    assert_eq!(failure(error).code, ErrorCode::Forbidden);
    assert_eq!(s.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_job_on_a_processing_key_answers_a_retryable_conflict() {
    let s = setup();
    let identity = IdempotencyIdentity::new("user", "1", "job-count", "k-crashed");
    assert_eq!(
        s.store.claim(&identity, "any-hash").await.unwrap(),
        Claim::Claimed
    );
    let error = job("job-count", "1", Some("k-crashed"))
        .execute(&*s.invoker)
        .await
        .unwrap_err();
    assert!(error.retryable(), "{error:?}");
    assert_eq!(failure(error).code, ErrorCode::Conflict);
    assert_eq!(s.probe.total_runs(), 0);
}

/// A store that cannot be reached: no key is claimed and nothing is stored.
struct DownStore;

impl IdempotencyStore for DownStore {
    fn claim<'a>(
        &'a self,
        _: &'a IdempotencyIdentity,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Claim, StoreError>> {
        Box::pin(async { Err(StoreError::new("database is down")) })
    }

    fn complete<'a>(
        &'a self,
        _: &'a IdempotencyIdentity,
        _: &'a str,
        _: &'a StoredOutcome,
        _: Duration,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async { Err(StoreError::new("database is down")) })
    }

    fn prune(&self) -> BoxFuture<'_, Result<usize, StoreError>> {
        Box::pin(async { Err(StoreError::new("database is down")) })
    }
}

#[tokio::test]
async fn a_job_whose_key_cannot_be_claimed_retries_since_nothing_is_stored() {
    Log::all();
    let probe = Arc::new(Probe::default());
    let registry = RegistryBuilder::new()
        .add(JobCount(probe.clone(), Arc::new(Seen::default())))
        .build(&RegistryConfig::default())
        .unwrap();
    let bus = CapabilityBus::new(registry, Arc::new(DownStore));
    let invoker = bus.job_invoker(FakeUsers::with(&[1]) as Arc<dyn UserLoader<User>>);
    let error = job("job-count", "1", Some("k-down"))
        .execute(&*invoker)
        .await
        .unwrap_err();
    assert!(error.retryable(), "{error:?}");
    assert_eq!(failure(error).code, ErrorCode::Internal);
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn a_job_whose_mutating_run_fails_internal_fails_for_good_since_its_key_replays_it() {
    let s = setup();
    let queued = job("job-broken", "1", Some("k-broken"));
    let first = queued.clone().execute(&*s.invoker).await.unwrap_err();
    assert!(
        !first.retryable(),
        "a retry would only replay it: {first:?}"
    );
    assert!(
        matches!(&first, JobError::Stored(failure) if failure.code == ErrorCode::Internal),
        "{first:?}"
    );
    let text = first.to_string();
    assert!(text.contains("internal"), "{text}");
    assert!(text.contains("replays"), "{text}");

    // Run again by hand, the key still replays the stored failure and never runs `run`.
    let second = queued.execute(&*s.invoker).await.unwrap_err();
    assert!(!second.retryable(), "{second:?}");
    assert!(
        matches!(&second, JobError::Stored(failure) if failure.code == ErrorCode::Internal),
        "{second:?}"
    );
    assert_eq!(s.probe.runs("job-broken"), 1, "the stored outcome replays");
}

#[tokio::test]
async fn a_job_whose_read_only_run_fails_internal_retries_and_runs_again() {
    let s = setup();
    s.bus
        .dispatch("job-flaky", &User { id: 1 }, name(), None)
        .await
        .unwrap();
    let queued = s.queue.only();
    assert_eq!(queued.idempotency_key, None);
    for attempt in 1..=2 {
        let error = queued.clone().execute(&*s.invoker).await.unwrap_err();
        assert!(error.retryable(), "{error:?}");
        assert_eq!(failure(error).code, ErrorCode::Internal);
        assert_eq!(s.probe.runs("job-flaky"), attempt, "each retry runs it");
    }
}

#[tokio::test]
async fn a_job_whose_capability_fails_otherwise_fails_without_retry() {
    let s = setup();
    for (queued, code) in [
        (job("job-refused", "1", Some("k-d")), ErrorCode::DomainError),
        (job("gone", "1", Some("k-g")), ErrorCode::NotFound),
        (
            {
                let mut queued = job("job-count", "1", Some("k-v"));
                queued.input = json!({ "name": 7 });
                queued
            },
            ErrorCode::ValidationFailed,
        ),
    ] {
        let error = queued.execute(&*s.invoker).await.unwrap_err();
        assert!(!error.retryable(), "{error:?}");
        assert!(error.to_string().contains(code.as_str()), "{error}");
        assert_eq!(failure(error).code, code);
    }
}

#[tokio::test]
async fn a_capability_job_round_trips_through_json() {
    let mut queued = job("job-count", "1", Some("k-1"));
    queued.input = create_body();
    let encoded = serde_json::to_value(&queued).unwrap();
    assert_eq!(
        encoded,
        json!({
            "capability": "job-count",
            "user_id": "1",
            "input": create_body(),
            "idempotency_key": "k-1",
        })
    );
    let decoded: CapabilityJob = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, queued);
}
