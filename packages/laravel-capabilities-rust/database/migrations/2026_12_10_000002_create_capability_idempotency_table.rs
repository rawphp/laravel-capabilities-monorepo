use laravel::db::Transaction;

/// One row per idempotency key: `processing` while the capability runs, then `completed` with
/// its stored outcome until `expires_at` (unix seconds). The daily `capabilities:prune` deletes
/// expired completed rows; a `processing` row is only ever deleted by an operator.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("capability_idempotency", |table| {
            table.id();
            table.string("actor_type").length(64);
            table.string("actor_id").length(128);
            table.string("capability").length(128);
            table.string("idempotency_key").length(128);
            table.string("status").length(16);
            table.char("request_hash").length(64);
            table.text("outcome").nullable();
            table.big_integer("expires_at").nullable();
            table.big_integer("created_at");

            table
                .unique(["actor_type", "actor_id", "capability", "idempotency_key"])
                .name("capability_idempotency_identity_unique");
            table.index(["status", "expires_at"]);
        })
        .await
}
