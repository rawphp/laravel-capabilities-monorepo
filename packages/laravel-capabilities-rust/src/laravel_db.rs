//! [`Db`] on Laravel for Rust's database layer.
//!
//! This is the crate's one coverage exclusion: it only forwards to `laravel::db`, which needs a
//! live database. Every statement it runs is built, every driver mapped to its dialect and
//! every column value converted by the tested code in `sql/`.

use laravel::db::{self, AssertSqlSafe, Connection};

use crate::BoxFuture;
use crate::error::StoreError;
use crate::sql::{Column, Db, Dialect, SqlValue};

/// The SQL stores' [`Db`] on a Laravel for Rust connection: the default one, or one named in
/// the app's database config.
///
/// The connection is looked up on each call, inside the running app, so the provider can be
/// built before the app boots. Reads use the writer, so a claim never reads a stale replica.
#[derive(Debug, Clone, Default)]
pub struct LaravelDb {
    connection: Option<String>,
}

impl LaravelDb {
    /// The app's default connection.
    pub fn new() -> Self {
        Self::default()
    }

    /// The connection registered under `name`.
    pub fn connection(name: impl Into<String>) -> Self {
        Self {
            connection: Some(name.into()),
        }
    }

    fn resolve(&self) -> Result<Connection, StoreError> {
        match &self.connection {
            Some(name) => db::connection(name),
            None => db::default_connection(),
        }
        .map_err(store_error)
    }
}

impl Db for LaravelDb {
    fn dialect(&self) -> Result<Dialect, StoreError> {
        Ok(self.resolve()?.driver().into())
    }

    fn select<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
        columns: &'a [Column],
    ) -> BoxFuture<'a, Result<Vec<Vec<SqlValue>>, StoreError>> {
        Box::pin(async move {
            let rows = bind(
                self.resolve()?.query(AssertSqlSafe(sql.to_string())),
                params,
            )
            .use_write_connection()
            .select()
            .await
            .map_err(store_error)?;
            rows.iter()
                .map(|row| {
                    columns
                        .iter()
                        .enumerate()
                        .map(|(index, column)| decode(row, index, *column))
                        .collect()
                })
                .collect()
        })
    }

    fn execute<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<u64, StoreError>> {
        Box::pin(async move {
            let result = bind(
                self.resolve()?.query(AssertSqlSafe(sql.to_string())),
                params,
            )
            .statement()
            .await
            .map_err(store_error)?;
            Ok(result.rows_affected())
        })
    }
}

fn bind(query: db::Query<'static>, params: &[SqlValue]) -> db::Query<'static> {
    params.iter().fold(query, |query, param| match param {
        SqlValue::Null => query.bind(Option::<i64>::None),
        SqlValue::Int(value) => query.bind(*value),
        SqlValue::Text(value) => query.bind(value.clone()),
    })
}

fn decode(row: &db::Row, index: usize, column: Column) -> Result<SqlValue, StoreError> {
    match column {
        Column::Int => row.try_get::<Option<i64>>(index).map(SqlValue::from),
        Column::Text => row.try_get::<Option<String>>(index).map(SqlValue::from),
    }
    .map_err(store_error)
}

fn store_error(error: laravel::Error) -> StoreError {
    StoreError::new(error.to_string())
}
