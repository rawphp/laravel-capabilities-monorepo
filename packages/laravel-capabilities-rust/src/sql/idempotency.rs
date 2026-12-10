//! The idempotency store on the `capability_idempotency` table.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::{Clock, Column, Db, Row, SqlValue, tables, unix_seconds};
use crate::BoxFuture;
use crate::error::StoreError;
use crate::idempotency::{
    Claim, IdempotencyIdentity, IdempotencyRow, IdempotencyStore, StoredOutcome,
};

const TABLE: &str = tables::IDEMPOTENCY;

const UPSERT_CLAIM: &str = "INSERT INTO capability_idempotency (actor_type, actor_id, capability, idempotency_key, status, request_hash, outcome, expires_at, created_at) VALUES (?, ?, ?, ?, 'processing', ?, NULL, NULL, ?) ON CONFLICT (actor_type, actor_id, capability, idempotency_key) DO UPDATE SET status = 'processing', request_hash = excluded.request_hash, outcome = NULL, expires_at = NULL, created_at = excluded.created_at WHERE capability_idempotency.status = 'completed' AND capability_idempotency.expires_at <= ?";
const INSERT_IGNORE_CLAIM: &str = "INSERT IGNORE INTO capability_idempotency (actor_type, actor_id, capability, idempotency_key, status, request_hash, outcome, expires_at, created_at) VALUES (?, ?, ?, ?, 'processing', ?, NULL, NULL, ?)";
const TAKEOVER: &str = "UPDATE capability_idempotency SET status = 'processing', request_hash = ?, outcome = NULL, expires_at = NULL, created_at = ? WHERE actor_type = ? AND actor_id = ? AND capability = ? AND idempotency_key = ? AND status = 'completed' AND expires_at <= ?";
const READ_ROW: &str = "SELECT status, request_hash, outcome FROM capability_idempotency WHERE actor_type = ? AND actor_id = ? AND capability = ? AND idempotency_key = ?";
const COMPLETE: &str = "UPDATE capability_idempotency SET status = 'completed', request_hash = ?, outcome = ?, expires_at = ? WHERE actor_type = ? AND actor_id = ? AND capability = ? AND idempotency_key = ? AND status = 'processing'";
const PRUNE_BATCH_MYSQL: &str =
    "DELETE FROM capability_idempotency WHERE status = 'completed' AND expires_at <= ? LIMIT 1000";
/// The outer condition repeats the inner one, so a row taken over after the subquery read it
/// is re-checked and kept.
const PRUNE_BATCH: &str = "DELETE FROM capability_idempotency WHERE id IN (SELECT id FROM capability_idempotency WHERE status = 'completed' AND expires_at <= ? LIMIT 1000) AND status = 'completed' AND expires_at <= ?";
/// The `LIMIT` of each prune batch.
const PRUNE_BATCH_SIZE: u64 = 1000;

/// How often a claim is retried when the row it lost to is gone before it can be read.
const CLAIM_ATTEMPTS: usize = 3;

/// The identity columns and their widths, in characters, as the migration creates them.
const WIDTHS: [(&str, usize); 4] = [
    ("actor_type", tables::ACTOR_TYPE_WIDTH),
    ("actor_id", tables::ACTOR_ID_WIDTH),
    ("capability", tables::CAPABILITY_WIDTH),
    ("idempotency_key", tables::KEY_WIDTH),
];

/// The idempotency store on SQL.
///
/// A claim inserts a `processing` row, or takes over a `completed` row whose `expires_at` has
/// passed. A `processing` row is never replaced: a call that crashed mid-run leaves its key
/// answering `conflict` until an operator deletes the row. On PostgreSQL and SQLite the claim
/// is one atomic `INSERT … ON CONFLICT DO UPDATE … WHERE`. MySQL and MariaDB have no
/// conditional upsert, so there it is two statements, each atomic on its own: `INSERT IGNORE`,
/// then an `UPDATE` guarded to an expired completed row. InnoDB's `UPDATE` reads the latest
/// committed row, so two calls can never both claim.
pub struct SqlIdempotencyStore {
    db: Arc<dyn Db>,
    clock: Clock,
}

impl SqlIdempotencyStore {
    /// A store on `db`, on the system clock.
    pub fn new(db: Arc<dyn Db>) -> Self {
        Self {
            db,
            clock: Box::new(SystemTime::now),
        }
    }

    /// The same store on the given clock.
    pub fn with_clock(mut self, clock: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    fn sql(&self, sql: &str) -> Result<String, StoreError> {
        Ok(self.db.dialect()?.placeholders(sql))
    }

    async fn claim_row(
        &self,
        identity: &IdempotencyIdentity,
        request_hash: &str,
    ) -> Result<Claim, StoreError> {
        check_identity(identity)?;
        for _ in 0..CLAIM_ATTEMPTS {
            if self.try_claim(identity, request_hash).await? {
                return Ok(Claim::Claimed);
            }
            if let Some(row) = self.read(identity).await? {
                return Ok(Claim::Lost(row));
            }
        }
        Err(StoreError::new(format!(
            "The idempotency row for key \"{}\" vanished {CLAIM_ATTEMPTS} times between the claim and the read.",
            identity.key()
        )))
    }

    /// Insert a processing row, or take over an expired completed one. `true` when this call
    /// now owns the key.
    async fn try_claim(
        &self,
        identity: &IdempotencyIdentity,
        request_hash: &str,
    ) -> Result<bool, StoreError> {
        let now = unix_seconds(&self.clock);
        let dialect = self.db.dialect()?;
        let mut params = identity_params(identity);
        params.push(SqlValue::Text(request_hash.to_string()));
        params.push(SqlValue::Int(now));
        if !dialect.is_mysql() {
            params.push(SqlValue::Int(now));
            let sql = dialect.placeholders(UPSERT_CLAIM);
            return Ok(self.db.execute(&sql, &params).await? == 1);
        }
        if self.db.execute(INSERT_IGNORE_CLAIM, &params).await? == 1 {
            return Ok(true);
        }
        let mut params = vec![SqlValue::Text(request_hash.to_string()), SqlValue::Int(now)];
        params.extend(identity_params(identity));
        params.push(SqlValue::Int(now));
        Ok(self.db.execute(TAKEOVER, &params).await? == 1)
    }

    async fn read(
        &self,
        identity: &IdempotencyIdentity,
    ) -> Result<Option<IdempotencyRow>, StoreError> {
        let sql = self.sql(READ_ROW)?;
        let rows = self
            .db
            .select(
                &sql,
                &identity_params(identity),
                &[Column::Text, Column::Text, Column::Text],
            )
            .await?;
        rows.first()
            .map(|values| idempotency_row(values))
            .transpose()
    }

    async fn complete_row(
        &self,
        identity: &IdempotencyIdentity,
        request_hash: &str,
        outcome: &StoredOutcome,
        ttl: Duration,
    ) -> Result<(), StoreError> {
        check_identity(identity)?;
        // An outcome is a JSON value or a failure of strings and numbers: it always encodes.
        let stored = serde_json::to_string(outcome).expect("a stored outcome encodes as JSON");
        let ttl = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
        let expires_at = unix_seconds(&self.clock).saturating_add(ttl);
        let mut params = vec![
            SqlValue::Text(request_hash.to_string()),
            SqlValue::Text(stored),
            SqlValue::Int(expires_at),
        ];
        params.extend(identity_params(identity));
        let sql = self.sql(COMPLETE)?;
        match self.db.execute(&sql, &params).await? {
            1 => Ok(()),
            _ => Err(StoreError::new(format!(
                "The idempotency row for key \"{}\" is not processing; the outcome was not stored.",
                identity.key()
            ))),
        }
    }

    /// Delete expired completed rows in batches of [`PRUNE_BATCH_SIZE`], so no one statement
    /// holds the table's locks for long, until a batch deletes fewer.
    async fn prune_rows(&self) -> Result<usize, StoreError> {
        let dialect = self.db.dialect()?;
        let now = SqlValue::Int(unix_seconds(&self.clock));
        let (sql, params) = if dialect.is_mysql() {
            (PRUNE_BATCH_MYSQL.to_string(), vec![now])
        } else {
            (dialect.placeholders(PRUNE_BATCH), vec![now.clone(), now])
        };
        let mut deleted: u64 = 0;
        loop {
            let batch = self.db.execute(&sql, &params).await?;
            deleted = deleted.saturating_add(batch);
            if batch < PRUNE_BATCH_SIZE {
                return Ok(usize::try_from(deleted).unwrap_or(usize::MAX));
            }
        }
    }
}

impl IdempotencyStore for SqlIdempotencyStore {
    fn claim<'a>(
        &'a self,
        identity: &'a IdempotencyIdentity,
        request_hash: &'a str,
    ) -> BoxFuture<'a, Result<Claim, StoreError>> {
        Box::pin(self.claim_row(identity, request_hash))
    }

    fn complete<'a>(
        &'a self,
        identity: &'a IdempotencyIdentity,
        request_hash: &'a str,
        outcome: &'a StoredOutcome,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.complete_row(identity, request_hash, outcome, ttl))
    }

    fn prune(&self) -> BoxFuture<'_, Result<usize, StoreError>> {
        Box::pin(self.prune_rows())
    }
}

fn identity_params(identity: &IdempotencyIdentity) -> Vec<SqlValue> {
    [
        identity.actor_type(),
        identity.actor_id(),
        identity.capability(),
        identity.key(),
    ]
    .into_iter()
    .map(|value| SqlValue::Text(value.to_string()))
    .collect()
}

/// Refuse an identity MySQL would match to another identity's row: a value wider than its
/// column, which `INSERT IGNORE` truncates, or one that ends in a space, which `utf8mb4_bin`
/// ignores when it compares.
fn check_identity(identity: &IdempotencyIdentity) -> Result<(), StoreError> {
    let values = [
        identity.actor_type(),
        identity.actor_id(),
        identity.capability(),
        identity.key(),
    ];
    for ((column, width), value) in WIDTHS.into_iter().zip(values) {
        if value.chars().count() > width {
            return Err(StoreError::new(format!(
                "The idempotency {column} is too long: at most {width} characters."
            )));
        }
        if value.ends_with(' ') {
            return Err(StoreError::new(format!(
                "The idempotency {column} ends in a space."
            )));
        }
    }
    Ok(())
}

fn idempotency_row(values: &[SqlValue]) -> Result<IdempotencyRow, StoreError> {
    let row = Row::new(TABLE, values);
    let status = row.text(0, "status")?;
    let request_hash = row.text(1, "request_hash")?;
    let outcome = row.optional_text(2, "outcome")?;
    match (status, outcome) {
        ("processing", _) => Ok(IdempotencyRow::Processing),
        ("completed", Some(outcome)) => Ok(IdempotencyRow::Completed {
            request_hash: request_hash.to_string(),
            outcome: serde_json::from_str(outcome).map_err(|error| {
                StoreError::new(format!("{TABLE}.outcome is not a stored outcome: {error}"))
            })?,
        }),
        ("completed", None) => Err(row.malformed("outcome", "is null on a completed row")),
        (other, _) => Err(StoreError::new(format!(
            "{TABLE}.status \"{other}\" is neither processing nor completed."
        ))),
    }
}
