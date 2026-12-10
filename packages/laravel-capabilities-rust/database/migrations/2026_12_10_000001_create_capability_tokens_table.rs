use laravel::db::Transaction;

/// Bearer tokens for the `cli` and `http` callers. Only a token's SHA-256 hash is stored;
/// `expires_at` and `created_at` are unix seconds.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("capability_tokens", |table| {
            table.id();
            table.string("user_id").length(191).index();
            table.string("name").length(255);
            table.string("caller").length(16);
            table.char("token_hash").length(64).unique();
            table.big_integer("expires_at").nullable();
            table.big_integer("created_at");
        })
        .await
}
