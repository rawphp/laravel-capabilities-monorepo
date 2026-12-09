//! RS-010: the in-memory idempotency store claims once, keeps processing rows, replaces only
//! expired completed rows and prunes them.

mod common;

use std::time::Duration;

use common::TestClock;
use laravel_capabilities::{
    Claim, ErrorCode, Failure, IdempotencyIdentity, IdempotencyRow, IdempotencyStore,
    InMemoryIdempotencyStore, StoredOutcome,
};
use serde_json::json;

const DAY: Duration = Duration::from_secs(24 * 3600);

fn id(key: &str) -> IdempotencyIdentity {
    IdempotencyIdentity::new("user", "1", "ref-create", key)
}

fn store() -> (InMemoryIdempotencyStore, TestClock) {
    let clock = TestClock::default();
    (InMemoryIdempotencyStore::with_clock(clock.source()), clock)
}

#[tokio::test]
async fn a_key_is_claimed_once() {
    let (store, _) = store();
    assert!(store.is_empty());
    assert_eq!(store.claim(&id("k"), "h1").await.unwrap(), Claim::Claimed);
    assert_eq!(
        store.claim(&id("k"), "h1").await.unwrap(),
        Claim::Lost(IdempotencyRow::Processing)
    );
    assert_eq!(store.len(), 1);
    assert_eq!(store.row(&id("k")), Some(IdempotencyRow::Processing));
    assert_eq!(store.row(&id("other")), None);
}

#[tokio::test]
async fn a_completed_row_is_returned_to_the_next_claim() {
    let (store, _) = store();
    store.claim(&id("k"), "h1").await.unwrap();
    let outcome = StoredOutcome::Success(json!({ "count": 1 }));
    store.complete(&id("k"), "h1", &outcome, DAY).await.unwrap();
    assert_eq!(
        store.claim(&id("k"), "h2").await.unwrap(),
        Claim::Lost(IdempotencyRow::Completed {
            request_hash: "h1".to_string(),
            outcome
        })
    );
}

#[tokio::test]
async fn a_stored_failure_round_trips() {
    let (store, _) = store();
    let failure = Failure::new(ErrorCode::DomainError, "No.");
    store.claim(&id("k"), "h").await.unwrap();
    store
        .complete(&id("k"), "h", &StoredOutcome::Failure(failure.clone()), DAY)
        .await
        .unwrap();
    assert!(matches!(
        store.row(&id("k")),
        Some(IdempotencyRow::Completed { outcome: StoredOutcome::Failure(f), .. }) if f == failure
    ));
}

#[tokio::test]
async fn only_an_expired_completed_row_is_replaced() {
    let (store, clock) = store();
    store.claim(&id("done"), "h").await.unwrap();
    store
        .complete(&id("done"), "h", &StoredOutcome::Success(json!(1)), DAY)
        .await
        .unwrap();
    store.claim(&id("stuck"), "h").await.unwrap();

    clock.advance(DAY - Duration::from_secs(1));
    assert!(matches!(
        store.claim(&id("done"), "h").await.unwrap(),
        Claim::Lost(IdempotencyRow::Completed { .. })
    ));
    clock.advance(Duration::from_secs(1));
    assert_eq!(
        store.claim(&id("done"), "h2").await.unwrap(),
        Claim::Claimed
    );
    assert_eq!(store.row(&id("done")), Some(IdempotencyRow::Processing));

    clock.advance(DAY * 30);
    assert_eq!(
        store.claim(&id("stuck"), "h").await.unwrap(),
        Claim::Lost(IdempotencyRow::Processing)
    );
}

#[tokio::test]
async fn prune_removes_only_expired_completed_rows() {
    let (store, clock) = store();
    for key in ["a", "b", "c"] {
        store.claim(&id(key), "h").await.unwrap();
    }
    store
        .complete(
            &id("a"),
            "h",
            &StoredOutcome::Success(json!(1)),
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    store
        .complete(&id("b"), "h", &StoredOutcome::Success(json!(1)), DAY)
        .await
        .unwrap();
    assert_eq!(store.prune().await.unwrap(), 0);
    clock.advance(Duration::from_secs(60));
    assert_eq!(store.prune().await.unwrap(), 1);
    assert_eq!(store.row(&id("a")), None);
    clock.advance(DAY * 365);
    assert_eq!(store.prune().await.unwrap(), 1);
    assert_eq!(store.row(&id("c")), Some(IdempotencyRow::Processing));
    assert_eq!(store.len(), 1);
}

#[tokio::test]
async fn every_identity_component_scopes_the_key() {
    let (store, _) = store();
    let identities = [
        IdempotencyIdentity::new("user", "1", "ref-create", "k"),
        IdempotencyIdentity::new("system", "1", "ref-create", "k"),
        IdempotencyIdentity::new("user", "2", "ref-create", "k"),
        IdempotencyIdentity::new("user", "1", "ref-echo", "k"),
        IdempotencyIdentity::new("user", "1", "ref-create", "k2"),
    ];
    for identity in &identities {
        assert_eq!(
            store.claim(identity, "h").await.unwrap(),
            Claim::Claimed,
            "{identity:?}"
        );
    }
    assert_eq!(store.len(), identities.len());
    assert_eq!(identities[0].key(), "k");
    assert_eq!(identities[0].capability(), "ref-create");
    assert_eq!(identities[0].actor_type(), "user");
    assert_eq!(identities[0].actor_id(), "1");
}

#[tokio::test]
async fn completing_an_unclaimed_key_writes_the_row() {
    let store = InMemoryIdempotencyStore::default();
    store
        .complete(&id("k"), "h", &StoredOutcome::Success(json!(null)), DAY)
        .await
        .unwrap();
    assert!(matches!(
        store.row(&id("k")),
        Some(IdempotencyRow::Completed { .. })
    ));
    let real_clock = InMemoryIdempotencyStore::new();
    assert_eq!(
        real_clock.claim(&id("k"), "h").await.unwrap(),
        Claim::Claimed
    );
}
