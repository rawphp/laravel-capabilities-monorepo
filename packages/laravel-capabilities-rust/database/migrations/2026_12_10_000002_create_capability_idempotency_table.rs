use laravel::db::Transaction;

use crate::sql::tables;

/// One row per idempotency key: `processing` while the capability runs, then `completed` with
/// its stored outcome until `expires_at` (unix seconds). The daily `capabilities:prune` deletes
/// expired completed rows; a `processing` row is only ever deleted by an operator. The columns
/// are in [`tables::idempotency`](crate::sql::tables).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create(tables::IDEMPOTENCY, tables::idempotency)
        .await
}
