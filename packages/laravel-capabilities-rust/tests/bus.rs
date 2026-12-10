//! RS-008, RS-010, RS-011, RS-015 on the in-process entry point: `CapabilityBus<U>::invoke`
//! enters at the name lookup and runs the same stages as `Api::handle`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{
    CreateInput, MessageInput, Probe, RefCreate, RefEcho, User, harness, harness_with, user,
};
use laravel_capabilities::prelude::*;
use laravel_capabilities::{
    BoxFuture, CapabilityBus, Claim, ErrorCode, Failure, IdempotencyIdentity, IdempotencyRow,
    IdempotencyStore, InMemoryIdempotencyStore, Invoked, RegistryBuilder, RegistryConfig,
    StoreError, StoredOutcome,
};
use serde_json::{Value, json};

fn create_input() -> CreateInput {
    serde_json::from_value(common::create_body()).unwrap()
}

fn identity(user_id: i64, capability: &str, key: &str) -> IdempotencyIdentity {
    IdempotencyIdentity::new("user", user_id.to_string(), capability, key)
}

#[tokio::test]
async fn a_typed_invoke_runs_and_returns_the_output() {
    let h = harness();
    let out = h
        .bus
        .invoke::<RefEcho>(
            user(1),
            Caller::Cli,
            &MessageInput {
                message: "hi".into(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        out,
        Invoked {
            data: json!({ "message": "hi" }),
            idempotent_replay: false
        }
    );
    assert_eq!(h.probe.runs("ref-echo"), 1);
}

#[tokio::test]
async fn a_typed_input_is_validated_against_the_schema_like_http() {
    let h = harness();
    let mut input = create_input();
    input.quantity = 0;
    let failure = h
        .bus
        .invoke::<RefCreate>(user(1), Caller::Cli, &input, Some("k1"))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(failure.violations[0].field, "quantity");
    assert_eq!(h.probe.runs("ref-create"), 0);
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn an_unknown_name_is_not_found() {
    let h = harness();
    let failure = h
        .bus
        .invoke_value("nope", user(1), Caller::Cli, json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::NotFound);
    assert_eq!(failure.http_status, 404);
    assert_eq!(failure.message, "Unknown capability \"nope\".");
}

#[tokio::test]
async fn a_typed_invoke_of_an_unregistered_capability_is_not_found() {
    let probe = Arc::new(Probe::default());
    let h = harness_with(
        RegistryBuilder::new().add(RefEcho(probe.clone())),
        &RegistryConfig::default(),
        probe,
    );
    let failure = h
        .bus
        .invoke::<RefCreate>(user(1), Caller::Cli, &create_input(), None)
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_surface_the_capability_does_not_allow_is_forbidden_and_never_runs() {
    let h = harness();
    let failure = h
        .bus
        .invoke_value(
            "ref-http-only",
            user(1),
            Caller::Cli,
            json!({ "name": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(failure.http_status, 403);
    assert_eq!(h.probe.total_runs(), 0);
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn a_surface_disabled_globally_is_forbidden_for_every_capability() {
    let h = harness();
    for name in ["ref-echo", "ref-create", "ref-http-only"] {
        let failure = h
            .bus
            .invoke_value(name, user(1), Caller::Artisan, json!({}), Some("k1"))
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Forbidden, "{name}");
    }
    assert_eq!(h.probe.total_runs(), 0);
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn a_malformed_key_is_validation_failed_before_schema_validation() {
    let h = harness();
    for key in ["has space", "slash/key", &"k".repeat(129), "ümlaut"] {
        let failure = h
            .bus
            .invoke_value(
                "ref-create",
                user(1),
                Caller::Cli,
                json!({ "bad": true }),
                Some(key),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::ValidationFailed, "{key}");
        assert_eq!(failure.violations.len(), 1, "{key}");
        assert_eq!(failure.violations[0].field, "idempotency_key", "{key}");
    }
    assert_eq!(h.probe.total_runs(), 0);
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn every_key_character_class_is_accepted() {
    let h = harness();
    for key in ["a", "A-z.0_9:x", &"k".repeat(128)] {
        h.bus
            .invoke_value(
                "ref-create",
                user(1),
                Caller::Cli,
                common::create_body(),
                Some(key),
            )
            .await
            .unwrap_or_else(|f| panic!("{key}: {f}"));
    }
    assert_eq!(h.store.len(), 3);
}

#[tokio::test]
async fn the_body_key_is_used_when_no_explicit_key_is_given_and_is_removed_before_validation() {
    let h = harness();
    let mut body = common::create_body();
    body["idempotency_key"] = json!("from-body");
    h.bus
        .invoke_value("ref-create", user(1), Caller::Cli, body.clone(), None)
        .await
        .unwrap();
    assert!(
        h.store
            .row(&identity(1, "ref-create", "from-body"))
            .is_some()
    );

    let replay = h
        .bus
        .invoke_value("ref-create", user(1), Caller::Cli, body.clone(), Some(""))
        .await
        .unwrap();
    assert!(
        replay.idempotent_replay,
        "an empty explicit key falls back to the body key"
    );

    let explicit = h
        .bus
        .invoke_value("ref-create", user(1), Caller::Cli, body, Some("explicit"))
        .await
        .unwrap();
    assert!(
        !explicit.idempotent_replay,
        "the explicit key wins over the body key"
    );
    assert!(
        h.store
            .row(&identity(1, "ref-create", "explicit"))
            .is_some()
    );
    assert_eq!(h.probe.runs("ref-create"), 2);
}

#[tokio::test]
async fn a_body_key_that_is_not_a_string_is_dropped() {
    let h = harness();
    let mut body = common::create_body();
    body["idempotency_key"] = json!(42);
    h.bus
        .invoke_value("ref-create", user(1), Caller::Cli, body, None)
        .await
        .unwrap();
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn invalid_input_never_runs() {
    let h = harness();
    let failure = h
        .bus
        .invoke_value(
            "ref-echo",
            user(1),
            Caller::Cli,
            json!({ "message": 5, "extra": 1 }),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(failure.http_status, 422);
    let mut fields: Vec<_> = failure
        .violations
        .iter()
        .map(|v| v.field.as_str())
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["extra", "message"]);
    assert_eq!(h.probe.total_runs(), 0);
}

/// Its schema accepts any object, so input that passes the schema can still fail to deserialize.
struct Loose {
    #[allow(dead_code)]
    n: i64,
}

impl JsonSchema for Loose {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Loose".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "object" })
    }
}

impl Serialize for Loose {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        json!({ "n": self.n }).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Loose {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            n: i64,
        }
        Raw::deserialize(d).map(|r| Loose { n: r.n })
    }
}

struct LooseCap(Arc<Probe>);

impl Capability<User> for LooseCap {
    const NAME: &'static str = "loose";
    const DESCRIPTION: &'static str = "Schema accepts what serde rejects.";
    type Input = Loose;
    type Output = common::CountOutput;

    async fn authorize(&self, _: &Invocation<User>, _: &Loose) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _: &Invocation<User>,
        _: Loose,
    ) -> Result<common::CountOutput, DomainError> {
        Ok(common::CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

#[tokio::test]
async fn input_that_fails_to_deserialize_is_validation_failed_at_root() {
    assert!(AuditRecorder::results().is_empty());
    let probe = Arc::new(Probe::default());
    let h = harness_with(
        RegistryBuilder::new().add(LooseCap(probe.clone())),
        &RegistryConfig::default(),
        probe,
    );
    let failure = h
        .bus
        .invoke_value("loose", user(1), Caller::Cli, json!({}), Some("k"))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(failure.violations.len(), 1);
    assert_eq!(failure.violations[0].field, "(root)");
    assert!(
        failure.violations[0].message.contains("missing field"),
        "{:?}",
        failure.violations
    );
    assert_eq!(h.probe.total_runs(), 0);
    assert!(h.store.is_empty());
    assert!(
        AuditRecorder::results().is_empty(),
        "a deserialize failure writes no audit line"
    );
}

#[tokio::test]
async fn deny_is_forbidden_writes_no_row_and_never_runs() {
    let h = harness();
    let failure = h
        .bus
        .invoke_value(
            "ref-forbidden",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(failure.message, "This action is unauthorized.");
    assert_eq!(h.probe.total_runs(), 0);
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn the_invocation_carries_the_user_caller_and_capability() {
    struct Inspect;

    impl Capability<User> for Inspect {
        const NAME: &'static str = "inspect";
        const DESCRIPTION: &'static str = "Returns what its invocation says.";
        type Input = MessageInput;
        type Output = common::MessageOutput;

        async fn authorize(&self, cx: &Invocation<User>, _: &MessageInput) -> Decision {
            (cx.user().id == 7).into()
        }

        async fn run(
            &self,
            cx: &Invocation<User>,
            _: MessageInput,
        ) -> Result<common::MessageOutput, DomainError> {
            Ok(common::MessageOutput {
                message: format!("{} {} {}", cx.user().id, cx.caller(), cx.capability()),
            })
        }
    }

    let h = harness_with(
        RegistryBuilder::new().add(Inspect),
        &RegistryConfig::default(),
        Arc::default(),
    );
    let out = h
        .bus
        .invoke_value(
            "inspect",
            user(7),
            Caller::Artisan,
            json!({ "message": "" }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.data, json!({ "message": "7 artisan inspect" }));
    let denied = h
        .bus
        .invoke_value(
            "inspect",
            user(8),
            Caller::Artisan,
            json!({ "message": "" }),
            None,
        )
        .await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn the_same_key_and_body_replays_without_running_again() {
    let h = harness();
    let first = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    let second = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Http,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert_eq!(
        first,
        Invoked {
            data: json!({ "count": 1 }),
            idempotent_replay: false
        }
    );
    assert_eq!(
        second,
        Invoked {
            data: json!({ "count": 1 }),
            idempotent_replay: true
        }
    );
    assert_eq!(h.probe.runs("ref-create"), 1);
}

#[tokio::test]
async fn the_hash_ignores_key_order_and_explicit_defaults() {
    let h = harness();
    h.bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    let mut reordered = serde_json::Map::new();
    let body = common::create_body();
    for key in ["reference", "lines", "title", "address", "quantity"] {
        reordered.insert(key.to_string(), body[key].clone());
    }
    let replay = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            Value::Object(reordered),
            Some("k1"),
        )
        .await
        .unwrap();
    assert!(
        replay.idempotent_replay,
        "the omitted optional note hashes like an explicit null"
    );
    assert_eq!(h.probe.runs("ref-create"), 1);
}

#[tokio::test]
async fn the_same_key_with_another_body_is_a_conflict_that_is_not_retryable() {
    let h = harness();
    h.bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    let mut other = common::create_body();
    other["quantity"] = json!(3);
    let failure = h
        .bus
        .invoke_value("ref-create", user(1), Caller::Cli, other, Some("k1"))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Conflict);
    assert_eq!(failure.http_status, 409);
    assert!(!failure.retryable);
    assert_eq!(h.probe.runs("ref-create"), 1);
}

#[tokio::test]
async fn a_processing_row_is_a_retryable_conflict_that_names_the_key_even_past_its_ttl() {
    let h = harness();
    assert_eq!(
        h.store
            .claim(&identity(1, "ref-create", "stuck"), "whatever")
            .await
            .unwrap(),
        Claim::Claimed
    );

    for advance in [Duration::ZERO, Duration::from_secs(48 * 3600)] {
        h.clock.advance(advance);
        let failure = h
            .bus
            .invoke_value(
                "ref-create",
                user(1),
                Caller::Cli,
                common::create_body(),
                Some("stuck"),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Conflict);
        assert!(failure.retryable);
        assert!(failure.message.contains("\"stuck\""), "{}", failure.message);
        assert!(failure.message.contains("crashed"), "{}", failure.message);
    }
    assert_eq!(h.probe.runs("ref-create"), 0);
    assert_eq!(
        h.store.row(&identity(1, "ref-create", "stuck")),
        Some(IdempotencyRow::Processing)
    );
}

#[tokio::test]
async fn an_expired_completed_row_is_replaced_and_runs_again() {
    let h = harness();
    h.bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    h.clock.advance(Duration::from_secs(23 * 3600));
    let replay = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert!(replay.idempotent_replay);
    h.clock.advance(Duration::from_secs(3600));
    let fresh = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert_eq!(
        fresh,
        Invoked {
            data: json!({ "count": 2 }),
            idempotent_replay: false
        }
    );
}

#[tokio::test]
async fn the_ttl_comes_from_config() {
    let probe = Arc::new(Probe::default());
    let config = RegistryConfig {
        idempotency_ttl_hours: 1,
        ..common::reference_config()
    };
    let h = harness_with(common::reference_builder(&probe), &config, probe);
    h.bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    h.clock.advance(Duration::from_secs(3600));
    let fresh = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert!(!fresh.idempotent_replay);
}

#[tokio::test]
async fn a_key_is_scoped_to_the_user_and_the_capability() {
    let h = harness();
    h.bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    let other_user = h
        .bus
        .invoke_value(
            "ref-create",
            user(2),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert!(!other_user.idempotent_replay);
    let other_cap = h
        .bus
        .invoke_value(
            "ref-http-only",
            user(1),
            Caller::Http,
            json!({ "name": "x" }),
            Some("k1"),
        )
        .await
        .unwrap();
    assert!(!other_cap.idempotent_replay);
    assert_eq!(h.store.len(), 3);
}

#[tokio::test]
async fn a_read_only_capability_never_writes_a_row() {
    let h = harness();
    for _ in 0..2 {
        let out = h
            .bus
            .invoke_value(
                "ref-echo",
                user(1),
                Caller::Cli,
                json!({ "message": "hi" }),
                Some("k1"),
            )
            .await
            .unwrap();
        assert!(!out.idempotent_replay);
    }
    assert!(h.store.is_empty());
    assert_eq!(h.probe.runs("ref-echo"), 2);
}

#[tokio::test]
async fn a_mutating_call_without_a_key_runs_every_time() {
    let h = harness();
    for count in 1..=2 {
        let out = h
            .bus
            .invoke_value(
                "ref-create",
                user(1),
                Caller::Cli,
                common::create_body(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(out.data, json!({ "count": count }));
    }
    assert!(h.store.is_empty());
}

#[tokio::test]
async fn a_domain_error_is_stored_and_replayed() {
    let h = harness();
    let first = h
        .bus
        .invoke_value(
            "ref-domain-error",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(first.code, ErrorCode::DomainError);
    assert_eq!(first.http_status, 422);
    assert_eq!(first.message, "The reference capability always fails.");
    assert!(matches!(
        h.store.row(&identity(1, "ref-domain-error", "k1")),
        Some(IdempotencyRow::Completed {
            outcome: StoredOutcome::Failure(_),
            ..
        })
    ));
    let second = h
        .bus
        .invoke_value(
            "ref-domain-error",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(second, first);
    assert_eq!(h.probe.runs("ref-domain-error"), 1);
}

#[tokio::test]
async fn output_that_fails_its_schema_is_output_invalid_and_stored() {
    let h = harness();
    let first = h
        .bus
        .invoke_value(
            "ref-bad-output",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(first.code, ErrorCode::OutputInvalid);
    assert_eq!(first.http_status, 500);
    assert_eq!(first.violations[0].field, "count");
    let second = h
        .bus
        .invoke_value(
            "ref-bad-output",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(second, first);
    assert_eq!(h.probe.runs("ref-bad-output"), 1);
}

#[tokio::test]
async fn output_invalid_is_audited() {
    assert!(AuditRecorder::results().is_empty());
    let h = harness();
    let failure = h
        .bus
        .invoke_value(
            "ref-bad-output",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::OutputInvalid);
    assert_eq!(AuditRecorder::results(), ["output_invalid"]);
}

#[tokio::test]
async fn output_validation_can_be_turned_off() {
    let probe = Arc::new(Probe::default());
    let config = RegistryConfig {
        validate_output: false,
        ..common::reference_config()
    };
    let h = harness_with(common::reference_builder(&probe), &config, probe);
    let out = h
        .bus
        .invoke_value(
            "ref-bad-output",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.data, json!({ "count": "not-a-number" }));
}

#[tokio::test]
async fn revoked_access_never_replays() {
    let h = harness();
    let first = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert_eq!(first.data, json!({ "count": 1 }));
    h.probe.deny("ref-create");
    let failure = h
        .bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(h.probe.runs("ref-create"), 1);
}

/// A store whose every call fails, to drive the store error paths.
struct BrokenStore {
    claim: bool,
}

impl IdempotencyStore for BrokenStore {
    fn claim<'a>(
        &'a self,
        _: &'a IdempotencyIdentity,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Claim, StoreError>> {
        let claim = self.claim;
        Box::pin(async move {
            if claim {
                Ok(Claim::Claimed)
            } else {
                Err(StoreError::new("database is down"))
            }
        })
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

fn bus_with(store: BrokenStore) -> (CapabilityBus<User>, Arc<Probe>) {
    let probe = Arc::new(Probe::default());
    let registry = common::reference_builder(&probe)
        .build(&common::reference_config())
        .unwrap();
    (CapabilityBus::new(registry, Arc::new(store)), probe)
}

#[tokio::test]
async fn a_failing_claim_is_internal_and_never_runs() {
    let (bus, probe) = bus_with(BrokenStore { claim: false });
    let failure = bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Internal);
    assert_eq!(failure.http_status, 500);
    assert!(failure.retryable);
    assert!(
        !failure.message.contains("database"),
        "store details stay in the log"
    );
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn a_failing_store_after_run_still_returns_the_outcome() {
    let (bus, probe) = bus_with(BrokenStore { claim: true });
    let out = bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k1"),
        )
        .await
        .unwrap();
    assert_eq!(out.data, json!({ "count": 1 }));
    assert_eq!(probe.runs("ref-create"), 1);
    assert!(BrokenStore { claim: true }.prune().await.is_err());
}

#[tokio::test]
async fn the_bus_is_cheap_to_clone_and_shares_its_registry() {
    let h = harness();
    let clone = h.bus.clone();
    assert!(std::ptr::eq(clone.registry(), h.bus.registry()));
    let store = Arc::new(InMemoryIdempotencyStore::new());
    let bus = CapabilityBus::new(
        common::reference_builder(&h.probe)
            .build(&common::reference_config())
            .unwrap(),
        store,
    );
    assert_eq!(bus.registry().len(), 6);
}

#[test]
fn a_failure_round_trips_through_json() {
    let failure = Failure::new(ErrorCode::Conflict, "x").with_retryable(true);
    let back: Failure = serde_json::from_value(serde_json::to_value(&failure).unwrap()).unwrap();
    assert_eq!(back, failure);
}

thread_local! {
    static AUDIT_RESULTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Records the `result` of every `capabilities::audit` event, per thread. It is the global
/// subscriber: a scoped one (`set_default`) misses events whenever another test thread
/// registers the audit callsite first, because `tracing` then caches it as disabled.
struct AuditRecorder;

impl AuditRecorder {
    /// Install the recorder once and return the lines this thread has written so far.
    fn results() -> Vec<String> {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| tracing::subscriber::set_global_default(AuditRecorder).unwrap());
        AUDIT_RESULTS.with(|lines| lines.borrow().clone())
    }
}

impl tracing::Subscriber for AuditRecorder {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Result(String);
        impl tracing::field::Visit for Result {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "result" {
                    self.0 = value.to_string();
                }
            }

            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        if event.metadata().target() == "capabilities::audit" {
            let mut result = Result(String::new());
            event.record(&mut result);
            AUDIT_RESULTS.with(|lines| lines.borrow_mut().push(result.0));
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn runs_replays_and_denies_are_audited_and_other_early_exits_are_not() {
    assert!(AuditRecorder::results().is_empty());
    let h = harness();
    let call = |key: &'static str| {
        h.bus.invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some(key),
        )
    };

    call("k1").await.unwrap();
    assert_eq!(
        AuditRecorder::results(),
        ["success"],
        "a run writes one line"
    );
    assert!(call("k1").await.unwrap().idempotent_replay);
    assert_eq!(
        AuditRecorder::results(),
        ["success"; 2],
        "a replay writes one line"
    );

    let mut invalid = common::create_body();
    invalid["quantity"] = json!(0);
    let failure = h
        .bus
        .invoke_value("ref-create", user(1), Caller::Cli, invalid, Some("k2"))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(
        AuditRecorder::results().len(),
        2,
        "a validation failure writes none"
    );

    h.probe.deny("ref-create");
    assert_eq!(call("k2").await.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(
        AuditRecorder::results(),
        ["success", "success", "forbidden"],
        "an authorize deny writes one line"
    );

    let failure = h
        .bus
        .invoke_value(
            "ref-http-only",
            user(1),
            Caller::Cli,
            json!({ "message": "x" }),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(
        AuditRecorder::results(),
        ["success", "success", "forbidden", "forbidden"],
        "a surface deny writes one line"
    );

    let (bus, _) = bus_with(BrokenStore { claim: false });
    let failure = bus
        .invoke_value(
            "ref-create",
            user(1),
            Caller::Cli,
            common::create_body(),
            Some("k3"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Internal);
    assert_eq!(
        AuditRecorder::results().len(),
        4,
        "a failed claim writes none"
    );
}
