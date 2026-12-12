//! RS-016 and RS-017 on the in-process entry point: the `web` surface and `Caller::Web`, which
//! only server code passes, and `DomainError::internal`, whose detail goes only to the log.

mod common;

use std::sync::{Arc, Mutex};

use common::{CountOutput, MessageInput, NameInput, Probe, RefHttpOnly, User, user};
use laravel_capabilities::prelude::*;
use laravel_capabilities::{
    CapabilityBus, ErrorCode, Failure, IdempotencyIdentity, IdempotencyRow,
    InMemoryIdempotencyStore, RegistryBuilder, RegistryConfig, StoredOutcome,
};
use serde_json::json;

/// Every surface, the default; it reads `Caller::Web` from the invocation.
struct WebCount(Arc<Probe>);

impl Capability<User> for WebCount {
    const NAME: &'static str = "web-count";
    const DESCRIPTION: &'static str = "Mutating. Every surface; only a browser may call it.";
    type Input = NameInput;
    type Output = CountOutput;

    async fn authorize(&self, cx: &Invocation<User>, _input: &NameInput) -> Decision {
        (cx.caller() == Caller::Web).into()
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

/// Every surface; `run` reports an infrastructure failure, with a violation that repeats the
/// detail.
struct WebBroken(Arc<Probe>);

/// The detail `WebBroken` reports, which must reach the log and never the caller.
const DETAIL: &str = "connection refused: postgres://app@db-primary:5432";

impl Capability<User> for WebBroken {
    const NAME: &'static str = "web-broken";
    const DESCRIPTION: &'static str = "Mutating. run fails with internal.";
    type Input = MessageInput;
    type Output = CountOutput;

    async fn authorize(&self, _cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: MessageInput,
    ) -> Result<CountOutput, DomainError> {
        self.0.bump(Self::NAME);
        Err(DomainError::internal(DETAIL).with_violations(vec![Violation::new("dsn", DETAIL)]))
    }
}

struct Bus {
    bus: CapabilityBus<User>,
    probe: Arc<Probe>,
    store: Arc<InMemoryIdempotencyStore>,
}

/// A bus with `web-count`, `web-broken` and `ref-http-only` on the config's surfaces.
fn bus(surfaces: Option<&[&str]>) -> Bus {
    let probe = Arc::new(Probe::default());
    let mut config = RegistryConfig::default();
    if let Some(surfaces) = surfaces {
        config.surfaces = surfaces.iter().map(|name| name.to_string()).collect();
    }
    let registry = RegistryBuilder::<User>::new()
        .add(WebCount(probe.clone()))
        .add(WebBroken(probe.clone()))
        .add(RefHttpOnly(probe.clone()))
        .build(&config)
        .expect("the registry boots");
    let store = Arc::new(InMemoryIdempotencyStore::new());
    Bus {
        bus: CapabilityBus::new(registry, store.clone()),
        probe,
        store,
    }
}

/// The message an unkeyed `internal` failure carries.
const GENERIC_INTERNAL: &str = "The request could not be completed. Retry later.";

/// The message an `internal` failure stored on an idempotency key carries: that key replays it.
const STORED_INTERNAL: &str =
    "The request could not be completed. Retry with a new idempotency key.";

fn identity(capability: &str, key: &str) -> IdempotencyIdentity {
    IdempotencyIdentity::new("user", "1", capability, key)
}

#[tokio::test]
async fn a_web_caller_reaches_a_capability_on_every_surface_and_authorize_sees_it() {
    let b = bus(None);
    assert_eq!(b.bus.registry().global_surfaces(), Surfaces::all());
    assert_eq!(
        b.bus.registry().effective_surfaces("web-count"),
        Some(Surfaces::all())
    );
    let out = b
        .bus
        .invoke_value(
            "web-count",
            user(1),
            Caller::Web,
            json!({ "name": "a" }),
            Some("k1"),
        )
        .await
        .unwrap();
    assert_eq!(out.data, json!({ "count": 1 }));

    // A token holder on the same capability is refused by `authorize`, not by its surface.
    let failure = b
        .bus
        .invoke_value(
            "web-count",
            user(1),
            Caller::Http,
            json!({ "name": "a" }),
            Some("k2"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(failure.message, "This action is unauthorized.");
    assert_eq!(b.probe.runs("web-count"), 1);
    assert!(b.store.row(&identity("web-count", "k2")).is_none());
}

#[tokio::test]
async fn a_capability_that_narrows_its_surfaces_without_web_is_forbidden_to_a_web_caller() {
    let b = bus(None);
    let failure = b
        .bus
        .invoke_value(
            "ref-http-only",
            user(1),
            Caller::Web,
            json!({ "name": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(failure.http_status, 403);
    assert!(
        failure.message.contains("web surface"),
        "{}",
        failure.message
    );
    assert_eq!(b.probe.total_runs(), 0);
    assert!(b.store.is_empty());
}

#[tokio::test]
async fn config_that_leaves_web_out_is_forbidden_to_a_web_caller() {
    let b = bus(Some(&["http", "cli"]));
    assert_eq!(
        b.bus.registry().global_surfaces(),
        Surfaces::HTTP | Surfaces::CLI
    );
    let failure = b
        .bus
        .invoke_value(
            "web-count",
            user(1),
            Caller::Web,
            json!({ "name": "a" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert!(
        failure.message.contains("web surface"),
        "{}",
        failure.message
    );
    assert_eq!(b.probe.total_runs(), 0);
    assert!(b.store.is_empty());
}

#[tokio::test]
async fn config_that_names_only_web_narrows_every_other_caller_out() {
    let b = bus(Some(&["web"]));
    assert_eq!(b.bus.registry().global_surfaces(), Surfaces::WEB);
    for caller in [Caller::Http, Caller::Cli, Caller::Artisan] {
        let failure = b
            .bus
            .invoke_value("web-count", user(1), caller, json!({ "name": "a" }), None)
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Forbidden, "{caller}");
        assert_eq!(
            failure.message,
            format!("Capability \"web-count\" is not available on the {caller} surface."),
            "the surface refuses {caller} before authorize"
        );

        // `web-broken` allows every caller, so only the surface stops it.
        let failure = b
            .bus
            .invoke_value(
                "web-broken",
                user(1),
                caller,
                json!({ "message": "x" }),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Forbidden, "{caller}");
    }
    assert_eq!(b.probe.total_runs(), 0);
}

#[tokio::test]
async fn an_internal_error_from_run_is_a_generic_retryable_500_logged_stored_and_replayed() {
    let b = bus(None);
    let call = || {
        b.bus.invoke_value(
            "web-broken",
            user(1),
            Caller::Web,
            json!({ "message": "x" }),
            Some("k1"),
        )
    };

    let before = Log::errors().len();
    let first = call().await.unwrap_err();
    assert_eq!(first.code, ErrorCode::Internal);
    assert_eq!(first.http_status, 500);
    assert!(first.retryable);
    assert_eq!(first.cli_exit(), 1);
    assert!(
        first.violations.is_empty(),
        "the violations repeat the detail"
    );
    assert_eq!(
        first.message, STORED_INTERNAL,
        "the stored outcome replays, so the message asks for a new key"
    );
    assert!(
        !first.message.contains("postgres"),
        "the detail stays in the log"
    );
    let logged = Log::errors();
    assert_eq!(logged.len(), before + 1, "one error line: {logged:?}");
    let line = logged.last().unwrap();
    assert_eq!(line.level, tracing::Level::ERROR);
    assert!(line.text.contains(DETAIL), "{line:?}");
    assert!(
        line.text.contains("web-broken"),
        "the line names the capability: {line:?}"
    );

    let Some(IdempotencyRow::Completed {
        outcome: StoredOutcome::Failure(stored),
        ..
    }) = b.store.row(&identity("web-broken", "k1"))
    else {
        panic!("the internal outcome is stored on the claimed key");
    };
    assert_eq!(stored, first);
    assert!(
        !stored.message.contains("postgres"),
        "the detail is not stored"
    );

    let second = call().await.unwrap_err();
    assert_eq!(second, first, "the same key replays and never runs again");
    assert_eq!(b.probe.runs("web-broken"), 1);
}

#[tokio::test]
async fn an_unkeyed_internal_error_is_not_stored_and_says_retry_later() {
    let b = bus(None);
    for _ in 0..2 {
        let failure = b
            .bus
            .invoke_value(
                "web-broken",
                user(1),
                Caller::Web,
                json!({ "message": "x" }),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Internal);
        assert!(failure.retryable);
        assert_eq!(
            failure.message, GENERIC_INTERNAL,
            "nothing is stored to replay"
        );
        assert!(failure.violations.is_empty());
    }
    assert!(b.store.is_empty(), "an unkeyed invoke stores nothing");
    assert_eq!(b.probe.runs("web-broken"), 2, "each unkeyed call runs");
}

#[test]
fn an_internal_domain_error_keeps_its_detail_and_converts_to_a_generic_failure() {
    let error = DomainError::internal(DETAIL);
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(error.http_status(), 500);
    assert_eq!(error.message(), DETAIL);
    assert!(error.violations().is_empty());
    let error = error.with_violations(vec![Violation::new("dsn", DETAIL)]);
    assert_eq!(error.violations().len(), 1);
    assert_eq!(error.to_string(), format!("internal: {DETAIL}"));
    assert_eq!(
        error.clone().with_conflict_status().http_status(),
        500,
        "only domain_error takes 409"
    );

    let before = Log::errors().len();
    let failure = Failure::from(error);
    assert_eq!(failure.code, ErrorCode::Internal);
    assert_eq!(failure.http_status, 500);
    assert!(failure.retryable);
    assert_eq!(failure.message, GENERIC_INTERNAL);
    assert!(failure.violations.is_empty(), "the violations are dropped");
    let logged = Log::errors();
    assert_eq!(logged.len(), before + 1, "{logged:?}");
    assert!(logged.last().unwrap().text.contains(DETAIL));
}

#[test]
fn other_domain_errors_keep_their_message_and_log_nothing() {
    let before = Log::errors().len();
    for error in [
        DomainError::new("no"),
        DomainError::not_found("no"),
        DomainError::conflict("no"),
    ] {
        let failure = Failure::from(error);
        assert_eq!(failure.message, "no");
        assert!(!failure.retryable);
    }
    assert_eq!(Log::errors().len(), before);
}

#[tokio::test]
async fn the_audit_line_names_the_caller_that_invoked() {
    let b = bus(None);
    let before = Log::audits().len();
    let input = json!({ "name": "audit-secret" });
    b.bus
        .invoke_value("web-count", user(1), Caller::Web, input.clone(), Some("a1"))
        .await
        .unwrap();
    let denied = b
        .bus
        .invoke_value(
            "ref-http-only",
            user(1),
            Caller::Web,
            input.clone(),
            Some("a2"),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    b.bus
        .invoke_value("web-count", user(1), Caller::Http, input, Some("a3"))
        .await
        .unwrap_err();
    let audits = Log::audits();
    let lines: Vec<&str> = audits[before..]
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let expected = [
        ("web-count", "web", "success"),
        ("ref-http-only", "web", "forbidden"),
        ("web-count", "http", "forbidden"),
    ];
    for (line, (capability, caller, result)) in lines.iter().zip(expected) {
        assert!(
            line.contains(&format!("capability=\"{capability}\" ")),
            "{line}"
        );
        assert!(line.contains(&format!("caller=\"{caller}\" ")), "{line}");
        assert!(line.contains(&format!("result=\"{result}\" ")), "{line}");
        assert!(
            !line.contains("audit-secret"),
            "the audit line carries no input: {line}"
        );
    }
}

#[derive(Debug, Clone)]
struct Line {
    level: tracing::Level,
    target: String,
    text: String,
}

thread_local! {
    static LINES: std::cell::RefCell<Vec<Line>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The audit target the bus writes one line to per audited invocation.
const AUDIT: &str = "capabilities::audit";

/// Records every error-level event and every audit line, per thread, with its fields as text.
/// It is the global subscriber: a scoped one misses events whenever another test thread
/// registers the callsite first, because `tracing` then caches it as disabled.
struct Log;

impl Log {
    /// Install the recorder once and return the lines this thread has written so far.
    fn all() -> Vec<Line> {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| tracing::subscriber::set_global_default(Log).unwrap());
        LINES.with(|lines| lines.borrow().clone())
    }

    /// The error-level lines this thread has written so far.
    fn errors() -> Vec<Line> {
        Self::all()
            .into_iter()
            .filter(|line| line.level == tracing::Level::ERROR)
            .collect()
    }

    /// The audit lines this thread has written so far.
    fn audits() -> Vec<Line> {
        Self::all()
            .into_iter()
            .filter(|line| line.target == AUDIT)
            .collect()
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Text(Mutex<String>);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                let mut text = self.0.lock().unwrap();
                text.push_str(&format!("{}={:?} ", field.name(), value));
            }
        }
        let metadata = event.metadata();
        if *metadata.level() == tracing::Level::ERROR || metadata.target() == AUDIT {
            let mut text = Text(Mutex::new(String::new()));
            event.record(&mut text);
            let text = text.0.into_inner().unwrap();
            LINES.with(|lines| {
                lines.borrow_mut().push(Line {
                    level: *metadata.level(),
                    target: metadata.target().to_string(),
                    text,
                })
            });
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}
