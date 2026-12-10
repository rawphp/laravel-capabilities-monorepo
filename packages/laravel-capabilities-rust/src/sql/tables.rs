//! The two tables the SQL stores use: their names, their column widths and, with a database
//! feature, the definitions the crate's migrations create them from.
//!
//! The stores check a value against these widths before they send it, so a value that does not
//! fit is an error and never a silently truncated row.

/// Bearer tokens: one row per token.
pub(crate) const TOKENS: &str = "capability_tokens";
/// Idempotency claims: one row per (actor type, actor id, capability, key).
pub(crate) const IDEMPOTENCY: &str = "capability_idempotency";

/// `capability_tokens.user_id`. 191 keeps the index under MySQL's key limit on older row formats.
pub(crate) const USER_ID_WIDTH: usize = 191;
/// `capability_tokens.name`.
pub(crate) const NAME_WIDTH: usize = 255;
/// `capability_idempotency.actor_type`.
pub(crate) const ACTOR_TYPE_WIDTH: usize = 64;
/// `capability_idempotency.actor_id`.
pub(crate) const ACTOR_ID_WIDTH: usize = 128;
/// `capability_idempotency.capability`.
pub(crate) const CAPABILITY_WIDTH: usize = 128;
/// `capability_idempotency.idempotency_key`.
pub(crate) const KEY_WIDTH: usize = 128;

#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
pub(crate) use definitions::{idempotency, tokens};

#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
mod definitions {
    use laravel::db::schema::Blueprint;

    use super::*;

    /// `capability_tokens`. Only a token's SHA-256 hash is stored; `expires_at` and
    /// `created_at` are unix seconds.
    pub(crate) fn tokens(table: &mut Blueprint) {
        table.id();
        table.string("user_id").length(USER_ID_WIDTH as u32).index();
        table.string("name").length(NAME_WIDTH as u32);
        table.string("caller").length(16);
        table.char("token_hash").length(64).unique();
        table.big_integer("expires_at").nullable();
        table.big_integer("created_at");
    }

    /// `capability_idempotency`. The identity compares byte for byte on every dialect: on MySQL
    /// and MariaDB the table is `utf8mb4` with the binary `utf8mb4_bin` collation, so keys or
    /// actor ids that differ only in case or accents are different rows, as they are on
    /// PostgreSQL and SQLite. That collation ignores trailing spaces, so the store refuses a value
    /// that ends in one. The outcome is `LONGTEXT` on MySQL and MariaDB, where `TEXT`
    /// holds only 64 KiB.
    pub(crate) fn idempotency(table: &mut Blueprint) {
        table.charset("utf8mb4");
        table.collation("utf8mb4_bin");
        table.id();
        table.string("actor_type").length(ACTOR_TYPE_WIDTH as u32);
        table.string("actor_id").length(ACTOR_ID_WIDTH as u32);
        table.string("capability").length(CAPABILITY_WIDTH as u32);
        table.string("idempotency_key").length(KEY_WIDTH as u32);
        table.string("status").length(16);
        table.char("request_hash").length(64);
        table.long_text("outcome").nullable();
        table.big_integer("expires_at").nullable();
        table.big_integer("created_at");

        table
            .unique(["actor_type", "actor_id", "capability", "idempotency_key"])
            .name("capability_idempotency_identity_unique");
        table.index(["status", "expires_at"]);
    }
}

#[cfg(all(test, feature = "mysql", feature = "postgres", feature = "sqlite"))]
mod tests {
    use laravel::config::database::{ConnectionConfig, Database};
    use laravel::db::DatabaseManager;
    use laravel::db::schema::Blueprint;

    use super::*;

    const DIALECTS: [&str; 3] = [
        "mysql://user:secret@127.0.0.1:1/app",
        "postgres://user:secret@127.0.0.1:1/app",
        "sqlite::memory:",
    ];

    /// The DDL `define` compiles to on the database at `url`, lowercased. Nothing connects:
    /// the connection is lazy and `to_sql` only compiles.
    fn ddl(url: &str, name: &str, define: fn(&mut Blueprint)) -> String {
        let manager = DatabaseManager::new(&Database::default(), ".");
        let connection = manager
            .connect(ConnectionConfig::new(url))
            .expect("the driver feature is on");
        connection
            .schema()
            .create(name, define)
            .to_sql()
            .expect("the table compiles")
            .join(";\n")
            .to_lowercase()
    }

    fn mysql(name: &str, define: fn(&mut Blueprint)) -> String {
        ddl(DIALECTS[0], name, define)
    }

    #[test]
    fn the_idempotency_identity_is_case_and_accent_sensitive_on_mysql() {
        let sql = mysql(IDEMPOTENCY, idempotency);
        assert!(
            sql.contains("default character set utf8mb4 collate utf8mb4_bin"),
            "{sql}"
        );
    }

    #[test]
    fn only_mysql_gets_a_charset_or_collation_and_every_dialect_compiles() {
        for url in &DIALECTS[1..] {
            let sql = ddl(url, IDEMPOTENCY, idempotency);
            assert!(!sql.contains("utf8mb4"), "{url}: {sql}");
            assert!(!sql.contains("collate"), "{url}: {sql}");
        }
    }

    #[test]
    fn the_stored_outcome_is_longtext_on_mysql() {
        let sql = mysql(IDEMPOTENCY, idempotency);
        assert!(sql.contains("`outcome` longtext null"), "{sql}");
    }

    #[test]
    fn the_identity_columns_are_as_wide_as_the_store_checks() {
        let sql = mysql(IDEMPOTENCY, idempotency);
        for (column, width) in [
            ("actor_type", ACTOR_TYPE_WIDTH),
            ("actor_id", ACTOR_ID_WIDTH),
            ("capability", CAPABILITY_WIDTH),
            ("idempotency_key", KEY_WIDTH),
        ] {
            let declared = format!("`{column}` varchar({width}) not null");
            assert!(sql.contains(&declared), "{declared} in {sql}");
        }
    }

    #[test]
    fn the_token_columns_are_as_wide_as_the_admin_checks() {
        let sql = mysql(TOKENS, tokens);
        for (column, width) in [("user_id", USER_ID_WIDTH), ("name", NAME_WIDTH)] {
            let declared = format!("`{column}` varchar({width}) not null");
            assert!(sql.contains(&declared), "{declared} in {sql}");
        }
    }

    /// A table's name, its migration body and the columns the stores read or write.
    type Table = (&'static str, fn(&mut Blueprint), &'static [&'static str]);

    #[test]
    fn each_table_has_every_column_the_stores_use_on_every_dialect() {
        let tables: [Table; 2] = [
            (
                TOKENS,
                tokens,
                &[
                    "id",
                    "user_id",
                    "name",
                    "caller",
                    "token_hash",
                    "expires_at",
                    "created_at",
                ],
            ),
            (
                IDEMPOTENCY,
                idempotency,
                &[
                    "id",
                    "actor_type",
                    "actor_id",
                    "capability",
                    "idempotency_key",
                    "status",
                    "request_hash",
                    "outcome",
                    "expires_at",
                    "created_at",
                ],
            ),
        ];
        for url in DIALECTS {
            for (name, define, columns) in tables {
                let sql = ddl(url, name, define).replace(['`', '"'], "");
                let create = sql.lines().next().unwrap_or_default();
                let body = create
                    .split_once(&format!("create table {name} ("))
                    .map(|(_, body)| body)
                    .unwrap_or_else(|| panic!("{url}: no create table {name} in {sql}"));
                let declared: Vec<&str> = body.split(", ").map(str::trim_start).collect();
                for column in columns {
                    assert!(
                        declared
                            .iter()
                            .any(|definition| definition.starts_with(&format!("{column} "))),
                        "{url}: {name}.{column} in {create}"
                    );
                }
            }
        }
    }

    #[test]
    fn each_dialect_makes_the_identity_and_the_token_hash_unique() {
        for url in DIALECTS {
            let idempotency = ddl(url, IDEMPOTENCY, idempotency).replace(['`', '"'], "");
            let identity = idempotency
                .lines()
                .find(|line| line.contains("capability_idempotency_identity_unique"))
                .unwrap_or_else(|| panic!("{url}: no identity index in {idempotency}"));
            assert!(identity.contains("unique"), "{url}: {identity}");
            assert!(
                identity.contains("(actor_type, actor_id, capability, idempotency_key)"),
                "{url}: {identity}"
            );
            let tokens = ddl(url, TOKENS, tokens).replace(['`', '"'], "");
            assert!(
                tokens.contains("capability_tokens_token_hash_unique")
                    && tokens.contains("(token_hash)"),
                "{url}: {tokens}"
            );
        }
    }
}
