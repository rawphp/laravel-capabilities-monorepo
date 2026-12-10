//! The stores on an SQL database: the idempotency store, the token resolver and the token admin
//! the `capabilities:token` command uses.
//!
//! They build every statement and map every row themselves and reach the database only through
//! the small [`Db`] trait, so a scripted fake can stand in for it in tests. Statements are
//! written with `?` placeholders; PostgreSQL gets them numbered `$1`, `$2`, … Supported
//! dialects: MySQL 8, MariaDB, PostgreSQL and SQLite.

use std::sync::Arc;
use std::time::SystemTime;

use crate::BoxFuture;
use crate::error::StoreError;

mod idempotency;
pub(crate) mod tables;
mod tokens;

pub use idempotency::SqlIdempotencyStore;
pub use tokens::{IssuedToken, SqlTokenResolver, SqlTokens, TokenError, parse_expiry};

/// The SQL dialect a [`Db`] speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    MySql,
    MariaDb,
    Postgres,
    Sqlite,
}

impl Dialect {
    /// MySQL and MariaDB: no `ON CONFLICT`, so a claim is `INSERT IGNORE` then a guarded
    /// `UPDATE`.
    fn is_mysql(self) -> bool {
        matches!(self, Dialect::MySql | Dialect::MariaDb)
    }

    /// `sql` with its `?` placeholders in this dialect's form. The statements this module
    /// builds hold no `?` outside a placeholder.
    fn placeholders(self, sql: &str) -> String {
        if self != Dialect::Postgres {
            return sql.to_string();
        }
        let mut out = String::with_capacity(sql.len() + 8);
        let mut n = 0;
        for c in sql.chars() {
            if c == '?' {
                n += 1;
                out.push('$');
                out.push_str(&n.to_string());
            } else {
                out.push(c);
            }
        }
        out
    }
}

/// The dialect of a Laravel for Rust connection's driver.
#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
impl From<laravel::db::Driver> for Dialect {
    fn from(driver: laravel::db::Driver) -> Self {
        use laravel::db::Driver;
        match driver {
            Driver::MySql => Dialect::MySql,
            Driver::MariaDb => Dialect::MariaDb,
            Driver::Postgres => Dialect::Postgres,
            Driver::Sqlite => Dialect::Sqlite,
        }
    }
}

/// A bound parameter or a selected column value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlValue {
    Null,
    Int(i64),
    Text(String),
}

/// A nullable integer column: `NULL` is [`SqlValue::Null`].
impl From<Option<i64>> for SqlValue {
    fn from(value: Option<i64>) -> Self {
        value.map_or(SqlValue::Null, SqlValue::Int)
    }
}

/// A nullable text column: `NULL` is [`SqlValue::Null`].
impl From<Option<String>> for SqlValue {
    fn from(value: Option<String>) -> Self {
        value.map_or(SqlValue::Null, SqlValue::Text)
    }
}

/// The type a selected column decodes to. Each column may also be `NULL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Int,
    Text,
}

/// The database the SQL stores run on: run one statement with bound parameters.
///
/// An implementation decodes each selected column as `columns` asks, `NULL` as
/// [`SqlValue::Null`], and passes `sql` to the driver unchanged.
pub trait Db: Send + Sync {
    /// The dialect the next statement runs in; an error when the connection cannot be reached.
    fn dialect(&self) -> Result<Dialect, StoreError>;

    /// Run a query and return its rows.
    fn select<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
        columns: &'a [Column],
    ) -> BoxFuture<'a, Result<Vec<Vec<SqlValue>>, StoreError>>;

    /// Run a statement and return the number of rows it changed.
    fn execute<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<u64, StoreError>>;
}

/// Finds the app's user by the id a token row stores. `Ok(None)` is a missing user.
pub trait UserLoader<U>: Send + Sync {
    fn find<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Arc<U>>, StoreError>>;
}

/// The clock the SQL stores read, as unix seconds.
type Clock = Box<dyn Fn() -> SystemTime + Send + Sync>;

fn unix_seconds(clock: &Clock) -> i64 {
    clock()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// One row as the stores read it: each accessor names the column it expected when the row
/// does not hold it.
struct Row<'a> {
    table: &'static str,
    values: &'a [SqlValue],
}

impl<'a> Row<'a> {
    fn new(table: &'static str, values: &'a [SqlValue]) -> Self {
        Self { table, values }
    }

    fn get(&self, index: usize, name: &str) -> Result<&'a SqlValue, StoreError> {
        self.values
            .get(index)
            .ok_or_else(|| self.malformed(name, "is missing"))
    }

    fn text(&self, index: usize, name: &str) -> Result<&'a str, StoreError> {
        match self.get(index, name)? {
            SqlValue::Text(value) => Ok(value),
            _ => Err(self.malformed(name, "is not text")),
        }
    }

    fn optional_text(&self, index: usize, name: &str) -> Result<Option<&'a str>, StoreError> {
        match self.get(index, name)? {
            SqlValue::Null => Ok(None),
            SqlValue::Text(value) => Ok(Some(value)),
            SqlValue::Int(_) => Err(self.malformed(name, "is not text")),
        }
    }

    fn int(&self, index: usize, name: &str) -> Result<i64, StoreError> {
        match self.optional_int(index, name)? {
            Some(value) => Ok(value),
            None => Err(self.malformed(name, "is null")),
        }
    }

    fn optional_int(&self, index: usize, name: &str) -> Result<Option<i64>, StoreError> {
        match self.get(index, name)? {
            SqlValue::Null => Ok(None),
            SqlValue::Int(value) => Ok(Some(*value)),
            SqlValue::Text(_) => Err(self.malformed(name, "is not an integer")),
        }
    }

    fn malformed(&self, name: &str, what: &str) -> StoreError {
        StoreError::new(format!("{}.{name} {what}.", self.table))
    }
}
