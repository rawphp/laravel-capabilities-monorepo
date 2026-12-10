use laravel::db::Transaction;

use crate::sql::tables;

/// Bearer tokens for the `cli` and `http` callers; the columns are in
/// [`tables::tokens`](crate::sql::tables).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create(tables::TOKENS, tables::tokens).await
}
