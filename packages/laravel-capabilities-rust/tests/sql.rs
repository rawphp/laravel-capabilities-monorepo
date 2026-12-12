//! RS-010, RS-006 and RS-013 on SQL: the idempotency store, the token resolver and the token
//! admin build their statements and map their rows through the `Db` trait. A scripted fake
//! `Db` answers every statement and records it, so each test asserts the exact SQL, its
//! parameters and the row mapping, per dialect.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::fake_db::{FakeDb, FakeUsers, Reply, Sent, int, text};
use common::{Probe, TestClock, User, create_body, reference_builder, reference_config, user};
use laravel_capabilities::prelude::*;
use laravel_capabilities::sql::{
    Column, Dialect, SqlIdempotencyStore, SqlTokenResolver, SqlTokens, SqlValue, TokenError,
    parse_expiry,
};
use laravel_capabilities::{
    CapabilityBus, Claim, ErrorCode, Failure, IdempotencyIdentity, IdempotencyRow,
    IdempotencyStore, StoredOutcome, TokenResolver, hash_token,
};
use serde_json::json;

/// The fixed "now" of every test clock, in unix seconds.
const NOW: i64 = 1_800_000_000;
const HASH: &str = "8c1f0b4a2d6e7f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a";

const ALL: [Dialect; 4] = [
    Dialect::MySql,
    Dialect::MariaDb,
    Dialect::Postgres,
    Dialect::Sqlite,
];

const UPSERT_CLAIM: &str = "INSERT INTO capability_idempotency (actor_type, actor_id, capability, idempotency_key, status, request_hash, outcome, expires_at, created_at) VALUES (?, ?, ?, ?, 'processing', ?, NULL, NULL, ?) ON CONFLICT (actor_type, actor_id, capability, idempotency_key) DO UPDATE SET status = 'processing', request_hash = excluded.request_hash, outcome = NULL, expires_at = NULL, created_at = excluded.created_at WHERE capability_idempotency.status = 'completed' AND capability_idempotency.expires_at <= ?";
const INSERT_IGNORE_CLAIM: &str = "INSERT IGNORE INTO capability_idempotency (actor_type, actor_id, capability, idempotency_key, status, request_hash, outcome, expires_at, created_at) VALUES (?, ?, ?, ?, 'processing', ?, NULL, NULL, ?)";
const TAKEOVER: &str = "UPDATE capability_idempotency SET status = 'processing', request_hash = ?, outcome = NULL, expires_at = NULL, created_at = ? WHERE actor_type = ? AND actor_id = ? AND capability = ? AND idempotency_key = ? AND status = 'completed' AND expires_at <= ?";
const READ_ROW: &str = "SELECT status, request_hash, outcome FROM capability_idempotency WHERE actor_type = ? AND actor_id = ? AND capability = ? AND idempotency_key = ?";
const COMPLETE: &str = "UPDATE capability_idempotency SET status = 'completed', request_hash = ?, outcome = ?, expires_at = ? WHERE actor_type = ? AND actor_id = ? AND capability = ? AND idempotency_key = ? AND status = 'processing'";
const PRUNE_BATCH_MYSQL: &str =
    "DELETE FROM capability_idempotency WHERE status = 'completed' AND expires_at <= ? LIMIT 1000";
const PRUNE_BATCH: &str = "DELETE FROM capability_idempotency WHERE id IN (SELECT id FROM capability_idempotency WHERE status = 'completed' AND expires_at <= ? LIMIT 1000) AND status = 'completed' AND expires_at <= ?";
const RESOLVE: &str =
    "SELECT user_id, caller, expires_at FROM capability_tokens WHERE token_hash = ?";
const ISSUE: &str = "INSERT INTO capability_tokens (user_id, name, caller, token_hash, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?)";
const ISSUED_ID: &str = "SELECT id FROM capability_tokens WHERE token_hash = ?";
const REVOKE: &str = "DELETE FROM capability_tokens WHERE id = ?";

/// `sql` as `dialect` receives it: PostgreSQL numbers its placeholders, the others keep `?`.
fn on(dialect: Dialect, sql: &str) -> String {
    if dialect != Dialect::Postgres {
        return sql.to_string();
    }
    let mut out = String::new();
    let mut n = 0;
    for c in sql.chars() {
        if c == '?' {
            n += 1;
            out.push_str(&format!("${n}"));
        } else {
            out.push(c);
        }
    }
    out
}

fn is_mysql(dialect: Dialect) -> bool {
    matches!(dialect, Dialect::MySql | Dialect::MariaDb)
}

fn sql_store(dialect: Dialect) -> (Arc<FakeDb>, SqlIdempotencyStore, TestClock) {
    let db = FakeDb::new(dialect);
    let clock = TestClock::default();
    let store = SqlIdempotencyStore::new(db.clone()).with_clock(clock.source());
    (db, store, clock)
}

fn identity() -> IdempotencyIdentity {
    IdempotencyIdentity::new("user", "7", "ref-create", "key-1")
}

fn identity_params() -> Vec<SqlValue> {
    vec![text("user"), text("7"), text("ref-create"), text("key-1")]
}

/// The claim parameters for `identity()` and `HASH` at `now`.
fn claim_params(dialect: Dialect, now: i64) -> Vec<SqlValue> {
    let mut params = identity_params();
    params.extend([text(HASH), int(now)]);
    if !is_mysql(dialect) {
        params.push(int(now));
    }
    params
}

fn takeover_params(now: i64) -> Vec<SqlValue> {
    let mut params = vec![text(HASH), int(now)];
    params.extend(identity_params());
    params.push(int(now));
    params
}

/// The replies that make a claim lose to an existing row, then read `row`.
fn losing(dialect: Dialect, row: Vec<SqlValue>) -> Vec<Reply> {
    let mut replies = if is_mysql(dialect) {
        vec![Reply::Affected(0), Reply::Affected(0)]
    } else {
        vec![Reply::Affected(0)]
    };
    replies.push(Reply::Rows(vec![row]));
    replies
}

fn execute(sql: String, params: Vec<SqlValue>) -> Sent {
    Sent {
        sql,
        params,
        columns: None,
    }
}

fn select(sql: String, params: Vec<SqlValue>, columns: Vec<Column>) -> Sent {
    Sent {
        sql,
        params,
        columns: Some(columns),
    }
}

// ---------------------------------------------------------------- claim

#[tokio::test]
async fn postgres_claims_in_one_upsert_with_numbered_placeholders() {
    let (db, store, _) = sql_store(Dialect::Postgres);
    db.reply([Reply::Affected(1)]);
    let claim = store.claim(&identity(), HASH).await.unwrap();
    assert_eq!(claim, Claim::Claimed);
    let sent = db.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].sql,
        "INSERT INTO capability_idempotency (actor_type, actor_id, capability, idempotency_key, status, request_hash, outcome, expires_at, created_at) VALUES ($1, $2, $3, $4, 'processing', $5, NULL, NULL, $6) ON CONFLICT (actor_type, actor_id, capability, idempotency_key) DO UPDATE SET status = 'processing', request_hash = excluded.request_hash, outcome = NULL, expires_at = NULL, created_at = excluded.created_at WHERE capability_idempotency.status = 'completed' AND capability_idempotency.expires_at <= $7"
    );
    assert_eq!(sent[0].params, claim_params(Dialect::Postgres, NOW));
    assert_eq!(sent[0].columns, None);
}

#[tokio::test]
async fn sqlite_claims_in_one_upsert() {
    let (db, store, _) = sql_store(Dialect::Sqlite);
    db.reply([Reply::Affected(1)]);
    assert_eq!(
        store.claim(&identity(), HASH).await.unwrap(),
        Claim::Claimed
    );
    assert_eq!(
        db.sent(),
        vec![execute(
            UPSERT_CLAIM.to_string(),
            claim_params(Dialect::Sqlite, NOW)
        )]
    );
}

#[tokio::test]
async fn mysql_8_and_mariadb_claim_a_new_key_with_one_insert_ignore() {
    for dialect in [Dialect::MySql, Dialect::MariaDb] {
        let (db, store, _) = sql_store(dialect);
        db.reply([Reply::Affected(1)]);
        assert_eq!(
            store.claim(&identity(), HASH).await.unwrap(),
            Claim::Claimed,
            "{dialect:?}"
        );
        assert_eq!(
            db.sent(),
            vec![execute(
                INSERT_IGNORE_CLAIM.to_string(),
                claim_params(dialect, NOW)
            )],
            "{dialect:?}"
        );
    }
}

#[tokio::test]
async fn mysql_8_and_mariadb_take_over_an_expired_completed_row_with_a_guarded_update() {
    for dialect in [Dialect::MySql, Dialect::MariaDb] {
        let (db, store, _) = sql_store(dialect);
        db.reply([Reply::Affected(0), Reply::Affected(1)]);
        assert_eq!(
            store.claim(&identity(), HASH).await.unwrap(),
            Claim::Claimed,
            "{dialect:?}"
        );
        assert_eq!(
            db.sent(),
            vec![
                execute(INSERT_IGNORE_CLAIM.to_string(), claim_params(dialect, NOW)),
                execute(TAKEOVER.to_string(), takeover_params(NOW)),
            ],
            "{dialect:?}"
        );
    }
}

#[tokio::test]
async fn postgres_and_sqlite_take_over_only_an_expired_completed_row_in_the_same_upsert() {
    // The upsert's `DO UPDATE ... WHERE` is the takeover: it rewrites a completed row whose
    // expiry is at or before the claim's now, and leaves a processing row alone.
    for (dialect, guard) in [
        (
            Dialect::Postgres,
            "WHERE capability_idempotency.status = 'completed' AND capability_idempotency.expires_at <= $7",
        ),
        (
            Dialect::Sqlite,
            "WHERE capability_idempotency.status = 'completed' AND capability_idempotency.expires_at <= ?",
        ),
    ] {
        let (db, store, clock) = sql_store(dialect);
        clock.advance(Duration::from_secs(90));
        db.reply([Reply::Affected(1)]);
        assert_eq!(
            store.claim(&identity(), HASH).await.unwrap(),
            Claim::Claimed
        );
        let sent = db.sent();
        assert_eq!(
            sent.len(),
            1,
            "{dialect:?}: one statement claims or takes over"
        );
        assert!(sent[0].sql.ends_with(guard), "{}", sent[0].sql);
        assert!(sent[0].sql.contains("SET status = 'processing'"));
        assert_eq!(sent[0].params[6], int(NOW + 90));
    }
}

#[tokio::test]
async fn a_lost_claim_reads_a_processing_row() {
    for dialect in ALL {
        let (db, store, _) = sql_store(dialect);
        db.reply(losing(
            dialect,
            vec![text("processing"), text(HASH), SqlValue::Null],
        ));
        assert_eq!(
            store.claim(&identity(), HASH).await.unwrap(),
            Claim::Lost(IdempotencyRow::Processing),
            "{dialect:?}"
        );
        let sent = db.sent();
        assert_eq!(
            sent.last().unwrap(),
            &select(
                on(dialect, READ_ROW),
                identity_params(),
                vec![Column::Text, Column::Text, Column::Text]
            ),
            "{dialect:?}"
        );
        assert_eq!(db.pending(), 0);
    }
}

#[tokio::test]
async fn a_lost_claim_reads_a_completed_row_with_its_hash_and_outcome() {
    let success = StoredOutcome::Success(json!({ "count": 3 }));
    let failure = StoredOutcome::Failure(Failure::new(ErrorCode::DomainError, "No stock."));
    for dialect in ALL {
        for outcome in [&success, &failure] {
            let (db, store, _) = sql_store(dialect);
            db.reply(losing(
                dialect,
                vec![
                    text("completed"),
                    text("other-hash"),
                    text(&serde_json::to_string(outcome).unwrap()),
                ],
            ));
            assert_eq!(
                store.claim(&identity(), HASH).await.unwrap(),
                Claim::Lost(IdempotencyRow::Completed {
                    request_hash: "other-hash".to_string(),
                    outcome: outcome.clone(),
                }),
                "{dialect:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_row_that_vanishes_between_the_claim_and_the_read_is_claimed_again() {
    let (db, store, _) = sql_store(Dialect::Postgres);
    db.reply([Reply::Affected(0), Reply::Rows(vec![]), Reply::Affected(1)]);
    assert_eq!(
        store.claim(&identity(), HASH).await.unwrap(),
        Claim::Claimed
    );
    assert_eq!(db.sent().len(), 3);
}

#[tokio::test]
async fn a_row_that_keeps_vanishing_is_a_store_error_after_three_attempts() {
    let (db, store, _) = sql_store(Dialect::MySql);
    for _ in 0..3 {
        db.reply([Reply::Affected(0), Reply::Affected(0), Reply::Rows(vec![])]);
    }
    let error = store.claim(&identity(), HASH).await.unwrap_err();
    assert!(error.to_string().contains("vanished"), "{error}");
    assert_eq!(db.sent().len(), 9);
    assert_eq!(db.pending(), 0);
}

#[tokio::test]
async fn a_malformed_row_is_a_store_error() {
    let rows = [
        vec![text("running"), text(HASH), SqlValue::Null],
        vec![text("completed"), text(HASH), SqlValue::Null],
        vec![text("completed"), text(HASH), text("{not json")],
        vec![
            text("completed"),
            text(HASH),
            text("{\"outcome\":\"maybe\"}"),
        ],
        vec![text("completed"), text(HASH), int(3)],
        vec![int(1), text(HASH), SqlValue::Null],
        vec![text("processing"), SqlValue::Null, SqlValue::Null],
        vec![text("processing")],
    ];
    for row in rows {
        let (db, store, _) = sql_store(Dialect::Sqlite);
        db.reply(losing(Dialect::Sqlite, row.clone()));
        assert!(
            store.claim(&identity(), HASH).await.is_err(),
            "{row:?} should be a store error"
        );
    }
}

#[tokio::test]
async fn an_identity_too_long_for_its_column_is_a_store_error_before_any_statement() {
    let cases = [
        IdempotencyIdentity::new("u".repeat(65), "7", "ref-create", "key-1"),
        IdempotencyIdentity::new("user", "7".repeat(129), "ref-create", "key-1"),
        IdempotencyIdentity::new("user", "7", "c".repeat(129), "key-1"),
        IdempotencyIdentity::new("user", "7", "ref-create", "k".repeat(129)),
    ];
    for identity in cases {
        let (db, store, _) = sql_store(Dialect::MySql);
        let error = store.claim(&identity, HASH).await.unwrap_err();
        assert!(error.to_string().contains("too long"), "{error}");
        let outcome = StoredOutcome::Success(json!(1));
        assert!(
            store
                .complete(&identity, HASH, &outcome, Duration::from_secs(60))
                .await
                .is_err()
        );
        assert!(db.sent().is_empty());
    }
    // Lengths are counted in characters, as the columns count them.
    let (db, store, _) = sql_store(Dialect::MySql);
    db.reply([Reply::Affected(1)]);
    let wide = IdempotencyIdentity::new("user", "é".repeat(128), "ref-create", "key-1");
    assert_eq!(store.claim(&wide, HASH).await.unwrap(), Claim::Claimed);
}

#[tokio::test]
async fn an_identity_ending_in_a_space_is_a_store_error_before_any_statement() {
    // MySQL's utf8mb4_bin pads with spaces when it compares, so "key-1 " would find "key-1".
    let cases = [
        IdempotencyIdentity::new("user ", "7", "ref-create", "key-1"),
        IdempotencyIdentity::new("user", "7 ", "ref-create", "key-1"),
        IdempotencyIdentity::new("user", "7", "ref-create ", "key-1"),
        IdempotencyIdentity::new("user", "7", "ref-create", "key-1 "),
    ];
    for identity in cases {
        for dialect in ALL {
            let (db, store, _) = sql_store(dialect);
            let error = store.claim(&identity, HASH).await.unwrap_err();
            assert!(error.to_string().contains("ends in a space"), "{error}");
            let outcome = StoredOutcome::Success(json!(1));
            let error = store
                .complete(&identity, HASH, &outcome, Duration::from_secs(60))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("ends in a space"), "{error}");
            assert!(db.sent().is_empty(), "{dialect:?}");
        }
    }
    // A space anywhere else, and a trailing tab, which no collation pads, are kept.
    for key in [" key-1", "key 1", "key-1\t"] {
        let (db, store, _) = sql_store(Dialect::MySql);
        db.reply([Reply::Affected(1)]);
        let identity = IdempotencyIdentity::new("user", "7", "ref-create", key);
        assert_eq!(
            store.claim(&identity, HASH).await.unwrap(),
            Claim::Claimed,
            "{key:?}"
        );
    }
}

#[tokio::test]
async fn an_unreachable_connection_is_a_store_error_before_any_statement() {
    let (db, store, _) = sql_store(Dialect::MySql);
    db.unreachable();
    assert_eq!(
        store
            .claim(&identity(), HASH)
            .await
            .unwrap_err()
            .to_string(),
        "no connection"
    );
    let outcome = StoredOutcome::Success(json!(1));
    assert_eq!(
        store
            .complete(&identity(), HASH, &outcome, Duration::from_secs(60))
            .await
            .unwrap_err()
            .to_string(),
        "no connection"
    );
    assert_eq!(
        store.prune().await.unwrap_err().to_string(),
        "no connection"
    );
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn a_failed_claim_statement_is_a_store_error() {
    for dialect in ALL {
        let (db, store, _) = sql_store(dialect);
        db.reply([Reply::Fail("deadlock")]);
        let error = store.claim(&identity(), HASH).await.unwrap_err();
        assert_eq!(error.to_string(), "deadlock");
    }
    let (db, store, _) = sql_store(Dialect::MySql);
    db.reply([Reply::Affected(0), Reply::Fail("lock wait timeout")]);
    assert!(store.claim(&identity(), HASH).await.is_err());
    let (db, store, _) = sql_store(Dialect::Postgres);
    db.reply([Reply::Affected(0), Reply::Fail("gone")]);
    assert!(store.claim(&identity(), HASH).await.is_err());
}

// ---------------------------------------------------------------- complete and prune

#[tokio::test]
async fn complete_stores_the_outcome_with_its_expiry_on_the_processing_row() {
    let outcomes = [
        (
            StoredOutcome::Success(json!({ "count": 1 })),
            r#"{"outcome":"success","value":{"count":1}}"#,
        ),
        (
            StoredOutcome::Failure(Failure::new(ErrorCode::NotFound, "Gone.")),
            r#"{"outcome":"failure","value":{"code":"not_found","message":"Gone.","http_status":404,"retryable":false,"violations":[]}}"#,
        ),
    ];
    for dialect in ALL {
        for (outcome, stored) in &outcomes {
            let (db, store, _) = sql_store(dialect);
            db.reply([Reply::Affected(1)]);
            store
                .complete(&identity(), HASH, outcome, Duration::from_secs(24 * 3600))
                .await
                .unwrap();
            let mut params = vec![text(HASH), text(stored), int(NOW + 24 * 3600)];
            params.extend(identity_params());
            assert_eq!(
                db.sent(),
                vec![execute(on(dialect, COMPLETE), params)],
                "{dialect:?}"
            );
        }
    }
}

#[tokio::test]
async fn complete_on_a_row_that_is_not_processing_is_a_store_error() {
    let (db, store, _) = sql_store(Dialect::Postgres);
    db.reply([Reply::Affected(0)]);
    let error = store
        .complete(
            &identity(),
            HASH,
            &StoredOutcome::Success(json!(null)),
            Duration::from_secs(60),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not processing"), "{error}");

    let (db, store, _) = sql_store(Dialect::Postgres);
    db.reply([Reply::Fail("disk full")]);
    let error = store
        .complete(
            &identity(),
            HASH,
            &StoredOutcome::Success(json!(null)),
            Duration::from_secs(60),
        )
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "disk full");
}

#[tokio::test]
async fn a_huge_ttl_saturates_instead_of_overflowing() {
    let (db, store, _) = sql_store(Dialect::Sqlite);
    db.reply([Reply::Affected(1)]);
    store
        .complete(
            &identity(),
            HASH,
            &StoredOutcome::Success(json!(1)),
            Duration::from_secs(u64::MAX),
        )
        .await
        .unwrap();
    assert_eq!(db.sent()[0].params[2], int(i64::MAX));
}

/// One prune batch as `dialect` receives it.
fn prune_batch(dialect: Dialect, now: i64) -> Sent {
    if is_mysql(dialect) {
        execute(PRUNE_BATCH_MYSQL.to_string(), vec![int(now)])
    } else {
        execute(on(dialect, PRUNE_BATCH), vec![int(now), int(now)])
    }
}

#[tokio::test]
async fn prune_deletes_only_expired_completed_rows() {
    for dialect in ALL {
        let (db, store, clock) = sql_store(dialect);
        clock.advance(Duration::from_secs(60));
        db.reply([Reply::Affected(4)]);
        assert_eq!(store.prune().await.unwrap(), 4, "{dialect:?}");
        let sent = db.sent();
        assert_eq!(sent, vec![prune_batch(dialect, NOW + 60)], "{dialect:?}");
        // A processing row has no expiry and is never matched.
        assert!(sent[0].sql.contains("status = 'completed'"));
        assert!(!sent[0].sql.contains("processing"));
    }
    let (db, store, _) = sql_store(Dialect::MySql);
    db.reply([Reply::Fail("read only")]);
    assert_eq!(store.prune().await.unwrap_err().to_string(), "read only");
}

#[tokio::test]
async fn prune_deletes_in_batches_of_a_thousand_until_one_comes_back_short() {
    for dialect in ALL {
        let (db, store, _) = sql_store(dialect);
        db.reply([
            Reply::Affected(1000),
            Reply::Affected(1000),
            Reply::Affected(999),
        ]);
        assert_eq!(store.prune().await.unwrap(), 2999, "{dialect:?}");
        assert_eq!(db.sent(), vec![prune_batch(dialect, NOW); 3], "{dialect:?}");
        assert_eq!(db.pending(), 0);
    }
    // A full last batch takes one more, empty, batch to finish.
    let (db, store, _) = sql_store(Dialect::Postgres);
    db.reply([Reply::Affected(1000), Reply::Affected(0)]);
    assert_eq!(store.prune().await.unwrap(), 1000);
    assert_eq!(db.sent().len(), 2);
    // A failed batch stops the prune with its error.
    let (db, store, _) = sql_store(Dialect::MySql);
    db.reply([Reply::Affected(1000), Reply::Fail("lock wait timeout")]);
    assert_eq!(
        store.prune().await.unwrap_err().to_string(),
        "lock wait timeout"
    );
}

#[tokio::test]
async fn the_store_runs_on_the_system_clock_by_default() {
    let db = FakeDb::new(Dialect::Sqlite);
    let store = SqlIdempotencyStore::new(db.clone());
    db.reply([Reply::Affected(0)]);
    store.prune().await.unwrap();
    let SqlValue::Int(now) = db.sent()[0].params[0] else {
        panic!("prune binds an integer");
    };
    assert!(now > 1_700_000_000, "{now}");
}

// ---------------------------------------------------------------- through the bus

fn sql_bus(dialect: Dialect) -> (Arc<FakeDb>, CapabilityBus<User>, Arc<Probe>, TestClock) {
    let (db, store, clock) = sql_store(dialect);
    let probe = Arc::new(Probe::default());
    let registry = reference_builder(&probe)
        .build(&reference_config())
        .unwrap();
    (
        db,
        CapabilityBus::new(registry, Arc::new(store)),
        probe,
        clock,
    )
}

/// Invoke `ref-create` for user 7 with key `key-1`, and return the request hash it claimed with.
async fn first_run(db: &FakeDb, bus: &CapabilityBus<User>) -> String {
    db.reply([Reply::Affected(1), Reply::Affected(1)]);
    let invoked = bus
        .invoke_value(
            "ref-create",
            user(7),
            Caller::Cli,
            create_body(),
            Some("key-1"),
        )
        .await
        .unwrap();
    assert_eq!(invoked.data, json!({ "count": 1 }));
    let SqlValue::Text(hash) = db.sent()[0].params[4].clone() else {
        panic!("the claim binds the request hash fifth");
    };
    hash
}

#[tokio::test]
async fn the_bus_claims_runs_and_completes_once_through_sql() {
    for dialect in ALL {
        let (db, bus, probe, _) = sql_bus(dialect);
        let hash = first_run(&db, &bus).await;
        assert_eq!(probe.runs("ref-create"), 1);
        let sent = db.sent();
        assert_eq!(sent.len(), 2, "{dialect:?}");
        assert_eq!(
            sent[0].sql,
            on(
                dialect,
                if is_mysql(dialect) {
                    INSERT_IGNORE_CLAIM
                } else {
                    UPSERT_CLAIM
                }
            )
        );
        let mut params = vec![
            text(&hash),
            text(r#"{"outcome":"success","value":{"count":1}}"#),
            int(NOW + 24 * 3600),
        ];
        params.extend(identity_params());
        assert_eq!(sent[1], execute(on(dialect, COMPLETE), params));
    }
}

#[tokio::test]
async fn the_bus_replays_a_completed_row_with_the_same_hash_without_running() {
    for dialect in ALL {
        let (db, bus, probe, _) = sql_bus(dialect);
        let hash = first_run(&db, &bus).await;
        db.reply(losing(
            dialect,
            vec![
                text("completed"),
                text(&hash),
                text(r#"{"outcome":"success","value":{"count":1}}"#),
            ],
        ));
        let invoked = bus
            .invoke_value(
                "ref-create",
                user(7),
                Caller::Cli,
                create_body(),
                Some("key-1"),
            )
            .await
            .unwrap();
        assert!(invoked.idempotent_replay, "{dialect:?}");
        assert_eq!(invoked.data, json!({ "count": 1 }));
        assert_eq!(probe.runs("ref-create"), 1, "{dialect:?}");
        assert_eq!(db.pending(), 0);
    }
}

#[tokio::test]
async fn the_bus_answers_conflict_for_a_completed_row_with_another_hash() {
    for dialect in ALL {
        let (db, bus, probe, _) = sql_bus(dialect);
        db.reply(losing(
            dialect,
            vec![
                text("completed"),
                text("a-different-hash"),
                text(r#"{"outcome":"success","value":{"count":1}}"#),
            ],
        ));
        let failure = bus
            .invoke_value(
                "ref-create",
                user(7),
                Caller::Cli,
                create_body(),
                Some("key-1"),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Conflict, "{dialect:?}");
        assert!(!failure.retryable);
        assert_eq!(probe.total_runs(), 0);
    }
}

#[tokio::test]
async fn a_processing_row_past_its_ttl_is_never_replaced_and_run_is_never_reached() {
    for dialect in ALL {
        let (db, bus, probe, clock) = sql_bus(dialect);
        // The row was claimed a day and an hour ago and never completed.
        clock.advance(Duration::from_secs(25 * 3600));
        db.reply(losing(
            dialect,
            vec![text("processing"), text("crashed-hash"), SqlValue::Null],
        ));
        let failure = bus
            .invoke_value(
                "ref-create",
                user(7),
                Caller::Cli,
                create_body(),
                Some("key-1"),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, ErrorCode::Conflict, "{dialect:?}");
        assert_eq!(failure.http_status, 409);
        assert!(failure.retryable);
        assert_eq!(failure.cli_exit(), 5);
        assert_eq!(probe.total_runs(), 0, "{dialect:?}");
        // Every write the claim sent is guarded to a completed row; none completes or deletes.
        let sent = db.sent();
        for statement in &sent {
            assert!(!statement.sql.starts_with("DELETE"), "{}", statement.sql);
            assert!(
                !statement.sql.contains("status = 'completed', request_hash"),
                "{}",
                statement.sql
            );
            if statement.sql.starts_with("UPDATE") || statement.sql.contains("ON CONFLICT") {
                let guard = statement.sql.replace("capability_idempotency.", "");
                assert!(
                    guard.contains("status = 'completed' AND expires_at <="),
                    "{}",
                    statement.sql
                );
            }
        }
        let now = NOW + 25 * 3600;
        assert_eq!(sent[0].params.get(5), Some(&int(now)));
        assert_eq!(db.pending(), 0);
    }
}

#[tokio::test]
async fn a_store_error_on_the_claim_is_internal_and_never_runs() {
    let (db, bus, probe, _) = sql_bus(Dialect::Postgres);
    db.reply([Reply::Fail("connection refused")]);
    let failure = bus
        .invoke_value(
            "ref-create",
            user(7),
            Caller::Cli,
            create_body(),
            Some("key-1"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Internal);
    assert!(!failure.message.contains("connection refused"));
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn a_mutating_call_without_a_key_sends_no_statement() {
    let (db, bus, probe, _) = sql_bus(Dialect::MySql);
    bus.invoke_value("ref-create", user(7), Caller::Cli, create_body(), None)
        .await
        .unwrap();
    assert_eq!(probe.runs("ref-create"), 1);
    assert!(db.sent().is_empty());
}

// ---------------------------------------------------------------- token resolver

fn sql_resolver(
    dialect: Dialect,
    users: &[i64],
) -> (
    Arc<FakeDb>,
    Arc<FakeUsers>,
    SqlTokenResolver<User>,
    TestClock,
) {
    let db = FakeDb::new(dialect);
    let users = FakeUsers::with(users);
    let clock = TestClock::default();
    let resolver = SqlTokenResolver::new(db.clone(), users.clone()).with_clock(clock.source());
    (db, users, resolver, clock)
}

fn token_row(user_id: &str, caller: &str, expires: Option<i64>) -> Vec<SqlValue> {
    vec![
        text(user_id),
        text(caller),
        expires.map_or(SqlValue::Null, int),
    ]
}

#[tokio::test]
async fn a_token_resolves_by_its_hash_to_its_user_and_caller() {
    for dialect in ALL {
        for (caller, expected) in [("cli", Caller::Cli), ("http", Caller::Http)] {
            let (db, users, resolver, _) = sql_resolver(dialect, &[7]);
            db.reply([Reply::Rows(vec![token_row("7", caller, None)])]);
            let (found, resolved_caller) = resolver.resolve("plain-token").await.unwrap().unwrap();
            assert_eq!(found.id, 7);
            assert_eq!(resolved_caller, expected);
            assert_eq!(
                db.sent(),
                vec![select(
                    on(dialect, RESOLVE),
                    vec![text(&hash_token("plain-token"))],
                    vec![Column::Text, Column::Text, Column::Int]
                )],
                "{dialect:?}"
            );
            assert_eq!(users.lookups(), vec!["7".to_string()]);
        }
    }
}

#[tokio::test]
async fn an_unknown_token_resolves_to_none() {
    let (db, users, resolver, _) = sql_resolver(Dialect::Postgres, &[7]);
    db.reply([Reply::Rows(vec![])]);
    assert!(resolver.resolve("nope").await.unwrap().is_none());
    assert!(users.lookups().is_empty());
}

#[tokio::test]
async fn a_token_expires_at_its_expiry() {
    let (db, users, resolver, _) = sql_resolver(Dialect::MySql, &[7]);
    db.reply([
        Reply::Rows(vec![token_row("7", "cli", Some(NOW))]),
        Reply::Rows(vec![token_row("7", "cli", Some(NOW - 1))]),
        Reply::Rows(vec![token_row("7", "cli", Some(NOW + 1))]),
    ]);
    assert!(resolver.resolve("t").await.unwrap().is_none());
    assert!(resolver.resolve("t").await.unwrap().is_none());
    assert!(resolver.resolve("t").await.unwrap().is_some());
    assert_eq!(users.lookups().len(), 1);
}

#[tokio::test]
async fn a_row_with_an_unknown_caller_resolves_to_none() {
    let mut callers = vec!["artisan", "web", "WEB", "agent", "MCP", "job", "", "CLI"];
    if !cfg!(feature = "mcp") {
        callers.push("mcp");
    }
    for caller in callers {
        let (db, users, resolver, _) = sql_resolver(Dialect::Sqlite, &[7]);
        db.reply([Reply::Rows(vec![token_row("7", caller, None)])]);
        assert!(resolver.resolve("t").await.unwrap().is_none(), "{caller}");
        assert!(users.lookups().is_empty());
    }
}

#[tokio::test]
async fn a_token_whose_user_is_missing_resolves_to_none() {
    let (db, users, resolver, _) = sql_resolver(Dialect::Postgres, &[7]);
    db.reply([Reply::Rows(vec![token_row("8", "cli", None)])]);
    assert!(resolver.resolve("t").await.unwrap().is_none());
    assert_eq!(users.lookups(), vec!["8".to_string()]);
}

#[tokio::test]
async fn a_malformed_token_row_or_a_failed_lookup_is_a_store_error() {
    let rows = [
        vec![int(7), text("cli"), SqlValue::Null],
        vec![text("7"), SqlValue::Null, SqlValue::Null],
        vec![text("7"), text("cli"), text("tomorrow")],
        vec![text("7"), text("cli")],
    ];
    for row in rows {
        let (db, _, resolver, _) = sql_resolver(Dialect::Postgres, &[7]);
        db.reply([Reply::Rows(vec![row.clone()])]);
        assert!(resolver.resolve("t").await.is_err(), "{row:?}");
    }
    let (db, _, resolver, _) = sql_resolver(Dialect::Postgres, &[7]);
    db.reply([Reply::Fail("timeout")]);
    assert_eq!(
        resolver.resolve("t").await.err().unwrap().to_string(),
        "timeout"
    );
    let (db, users, resolver, _) = sql_resolver(Dialect::Postgres, &[7]);
    users.fail();
    db.reply([Reply::Rows(vec![token_row("7", "cli", None)])]);
    assert!(resolver.resolve("t").await.is_err());
}

#[tokio::test]
async fn the_resolver_runs_on_the_system_clock_by_default() {
    let db = FakeDb::new(Dialect::Sqlite);
    let resolver = SqlTokenResolver::new(db.clone(), FakeUsers::with(&[7]));
    db.reply([
        Reply::Rows(vec![token_row("7", "cli", Some(1_000))]),
        Reply::Rows(vec![token_row("7", "cli", Some(i64::MAX))]),
    ]);
    assert!(resolver.resolve("t").await.unwrap().is_none());
    assert!(resolver.resolve("t").await.unwrap().is_some());
}

// ---------------------------------------------------------------- token admin (RS-013)

fn sql_tokens(dialect: Dialect, users: &[i64]) -> (Arc<FakeDb>, Arc<FakeUsers>, SqlTokens<User>) {
    let db = FakeDb::new(dialect);
    let users = FakeUsers::with(users);
    let clock = TestClock::default();
    let tokens = SqlTokens::new(db.clone(), users.clone())
        .with_clock(clock.source())
        .with_random(|| Ok([0xab; 32]));
    (db, users, tokens)
}

#[tokio::test]
async fn issue_stores_only_the_hash_and_returns_the_token_once() {
    for dialect in ALL {
        let (db, users, tokens) = sql_tokens(dialect, &[42]);
        db.reply([Reply::Affected(1), Reply::Rows(vec![vec![int(5)]])]);
        let issued = tokens.issue("42", "deploy", "cli", None).await.unwrap();
        let token = "ab".repeat(32);
        assert_eq!(issued.id, 5);
        assert_eq!(issued.token, token);
        assert_eq!(issued.expires_at, None);
        assert_eq!(users.lookups(), vec!["42".to_string()]);
        let hash = hash_token(&token);
        assert_eq!(
            db.sent(),
            vec![
                execute(
                    on(dialect, ISSUE),
                    vec![
                        text("42"),
                        text("deploy"),
                        text("cli"),
                        text(&hash),
                        SqlValue::Null,
                        int(NOW),
                    ]
                ),
                select(on(dialect, ISSUED_ID), vec![text(&hash)], vec![Column::Int]),
            ],
            "{dialect:?}"
        );
        for sent in db.sent() {
            assert!(
                !sent.params.contains(&text(&token)),
                "the plain token is never stored"
            );
        }
    }
}

#[tokio::test]
async fn issue_stores_the_expiry_and_the_http_caller() {
    let (db, _, tokens) = sql_tokens(Dialect::Postgres, &[42]);
    db.reply([Reply::Affected(1), Reply::Rows(vec![vec![int(6)]])]);
    let issued = tokens
        .issue("42", "browser", "http", Some("90d"))
        .await
        .unwrap();
    assert_eq!(issued.expires_at, Some(NOW + 90 * 86_400));
    let params = &db.sent()[0].params;
    assert_eq!(params[2], text("http"));
    assert_eq!(params[4], int(NOW + 90 * 86_400));
}

#[tokio::test]
async fn the_default_token_is_32_os_random_bytes_as_lowercase_hex() {
    let db = FakeDb::new(Dialect::Sqlite);
    let tokens = SqlTokens::new(db.clone(), FakeUsers::with(&[1]));
    db.reply([
        Reply::Affected(1),
        Reply::Rows(vec![vec![int(1)]]),
        Reply::Affected(1),
        Reply::Rows(vec![vec![int(2)]]),
    ]);
    let a = tokens.issue("1", "a", "cli", None).await.unwrap().token;
    let b = tokens.issue("1", "b", "cli", None).await.unwrap().token;
    for token in [&a, &b] {
        assert_eq!(token.len(), 64);
        assert!(
            token
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }
    assert_ne!(a, b);
}

#[tokio::test]
async fn issue_rejects_any_caller_but_cli_and_http_before_any_statement() {
    let mut callers = vec![
        "artisan",
        "web",
        "agent",
        "MCP",
        "job",
        "",
        "CLI",
        "messaging",
    ];
    if !cfg!(feature = "mcp") {
        callers.push("mcp");
    }
    for caller in callers {
        let (db, users, tokens) = sql_tokens(Dialect::MySql, &[42]);
        let error = tokens.issue("42", "n", caller, None).await.unwrap_err();
        assert_eq!(error, TokenError::InvalidCaller(caller.to_string()));
        let callers = if cfg!(feature = "mcp") {
            "cli, http or mcp"
        } else {
            "cli or http"
        };
        assert!(error.to_string().contains(callers), "{error}");
        assert!(db.sent().is_empty());
        assert!(users.lookups().is_empty());
    }
}

#[tokio::test]
async fn issue_rejects_a_bad_name_user_or_expiry_before_any_statement() {
    let (db, _, tokens) = sql_tokens(Dialect::MySql, &[42]);
    assert_eq!(
        tokens.issue("42", "", "cli", None).await.unwrap_err(),
        TokenError::InvalidName
    );
    assert_eq!(
        tokens.issue("42", "   ", "cli", None).await.unwrap_err(),
        TokenError::InvalidName
    );
    assert_eq!(
        tokens
            .issue("42", &"n".repeat(256), "cli", None)
            .await
            .unwrap_err(),
        TokenError::InvalidName
    );
    assert_eq!(
        tokens.issue("41", "n", "cli", None).await.unwrap_err(),
        TokenError::UnknownUser("41".to_string())
    );
    assert_eq!(
        tokens
            .issue(&"9".repeat(192), "n", "cli", None)
            .await
            .unwrap_err(),
        TokenError::UnknownUser("9".repeat(192))
    );
    assert_eq!(
        tokens
            .issue("42", "n", "cli", Some("soon"))
            .await
            .unwrap_err(),
        TokenError::InvalidExpiry("soon".to_string())
    );
    // An expiry past the end of time is refused too.
    assert_eq!(
        tokens
            .issue("42", "n", "cli", Some("106751991167300d"))
            .await
            .unwrap_err(),
        TokenError::InvalidExpiry("106751991167300d".to_string())
    );
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn issue_reports_store_and_random_failures() {
    let (db, users, tokens) = sql_tokens(Dialect::Postgres, &[42]);
    db.reply([Reply::Fail("duplicate key")]);
    assert_eq!(
        tokens.issue("42", "n", "cli", None).await.unwrap_err(),
        TokenError::Store(laravel_capabilities::StoreError::new("duplicate key"))
    );
    db.reply([Reply::Affected(1), Reply::Rows(vec![])]);
    assert!(matches!(
        tokens.issue("42", "n", "cli", None).await.unwrap_err(),
        TokenError::Store(_)
    ));
    db.reply([Reply::Affected(1), Reply::Rows(vec![vec![text("5")]])]);
    assert!(matches!(
        tokens.issue("42", "n", "cli", None).await.unwrap_err(),
        TokenError::Store(_)
    ));
    db.reply([Reply::Affected(1), Reply::Rows(vec![vec![SqlValue::Null]])]);
    assert!(matches!(
        tokens.issue("42", "n", "cli", None).await.unwrap_err(),
        TokenError::Store(_)
    ));
    users.fail();
    assert!(matches!(
        tokens.issue("42", "n", "cli", None).await.unwrap_err(),
        TokenError::Store(_)
    ));

    let db = FakeDb::new(Dialect::Postgres);
    let tokens = SqlTokens::new(db.clone(), FakeUsers::with(&[42]))
        .with_random(|| Err("no entropy".to_string()));
    let error = tokens.issue("42", "n", "cli", None).await.unwrap_err();
    assert_eq!(error, TokenError::Random("no entropy".to_string()));
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn revoke_deletes_the_row_by_id() {
    for dialect in ALL {
        let (db, _, tokens) = sql_tokens(dialect, &[]);
        db.reply([Reply::Affected(1)]);
        tokens.revoke(5).await.unwrap();
        assert_eq!(db.sent(), vec![execute(on(dialect, REVOKE), vec![int(5)])]);
    }
    let (db, _, tokens) = sql_tokens(Dialect::Sqlite, &[]);
    db.reply([Reply::Affected(0), Reply::Fail("locked")]);
    assert_eq!(tokens.revoke(9).await.unwrap_err(), TokenError::NotFound(9));
    assert!(matches!(
        tokens.revoke(9).await.unwrap_err(),
        TokenError::Store(_)
    ));
}

#[test]
fn expiry_is_a_positive_count_of_days_or_hours() {
    assert_eq!(parse_expiry("90d"), Ok(90 * 86_400));
    assert_eq!(parse_expiry("1d"), Ok(86_400));
    assert_eq!(parse_expiry("12h"), Ok(12 * 3_600));
    for bad in [
        "",
        "d",
        "h",
        "0d",
        "0h",
        "-1d",
        "+1d",
        "1w",
        "90",
        "1.5d",
        " 1d",
        "1D",
        "99999999999999999999d",
        "9223372036854775807d",
    ] {
        assert_eq!(
            parse_expiry(bad),
            Err(TokenError::InvalidExpiry(bad.to_string())),
            "{bad}"
        );
    }
}

#[test]
fn token_errors_say_what_was_wrong() {
    let cases = [
        (TokenError::InvalidCaller("agent".into()), "agent"),
        (TokenError::InvalidExpiry("soon".into()), "soon"),
        (TokenError::InvalidName, "name"),
        (TokenError::UnknownUser("41".into()), "41"),
        (TokenError::NotFound(9), "9"),
        (TokenError::Random("no entropy".into()), "no entropy"),
        (
            TokenError::Store(laravel_capabilities::StoreError::new("down")),
            "down",
        ),
    ];
    for (error, needle) in cases {
        assert!(error.to_string().contains(needle), "{error}");
    }
}

#[tokio::test]
async fn the_token_store_on_an_unreachable_connection_is_an_error_before_any_statement() {
    let (db, _, tokens) = sql_tokens(Dialect::MySql, &[42]);
    db.unreachable();
    assert!(tokens.issue("42", "deploy", "cli", None).await.is_err());
    assert!(tokens.revoke(5).await.is_err());
    let resolver = SqlTokenResolver::new(db.clone(), FakeUsers::with(&[42]));
    assert_eq!(
        resolver.resolve("t").await.err().unwrap().to_string(),
        "no connection"
    );
    assert!(db.sent().is_empty());
}

// ---------------------------------------------------------------- driver and column mapping

#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
#[test]
fn each_laravel_driver_maps_to_its_own_dialect() {
    use laravel::db::Driver;
    for (driver, dialect) in [
        (Driver::MySql, Dialect::MySql),
        (Driver::MariaDb, Dialect::MariaDb),
        (Driver::Postgres, Dialect::Postgres),
        (Driver::Sqlite, Dialect::Sqlite),
    ] {
        assert_eq!(Dialect::from(driver), dialect, "{driver:?}");
    }
}

#[test]
fn a_null_column_decodes_to_null_and_a_value_to_its_type() {
    assert_eq!(SqlValue::from(None::<i64>), SqlValue::Null);
    assert_eq!(SqlValue::from(Some(7_i64)), int(7));
    assert_eq!(SqlValue::from(None::<String>), SqlValue::Null);
    assert_eq!(SqlValue::from(Some("x".to_string())), text("x"));
}
