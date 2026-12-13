//! A scripted, recording [`Db`]: every statement is logged with its parameters and answered by
//! the next queued reply. A statement with no reply left panics, so a test names every
//! statement the code under test may send.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use laravel_capabilities::sql::{Column, Db, Dialect, SqlValue, UserLoader};
use laravel_capabilities::{BoxFuture, StoreError};

use super::User;

/// One statement as the fake received it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub sql: String,
    pub params: Vec<SqlValue>,
    /// The column types a `select` asked for; `None` for an `execute`.
    pub columns: Option<Vec<Column>>,
}

/// What the next statement answers.
#[derive(Debug, Clone)]
pub enum Reply {
    Rows(Vec<Vec<SqlValue>>),
    Affected(u64),
    Fail(&'static str),
}

pub struct FakeDb {
    dialect: Dialect,
    /// Set by [`FakeDb::unreachable`]: the connection cannot be resolved.
    unreachable: Mutex<bool>,
    replies: Mutex<VecDeque<Reply>>,
    sent: Mutex<Vec<Sent>>,
}

impl FakeDb {
    pub fn new(dialect: Dialect) -> Arc<Self> {
        Arc::new(Self {
            dialect,
            unreachable: Mutex::new(false),
            replies: Mutex::new(VecDeque::new()),
            sent: Mutex::new(Vec::new()),
        })
    }

    /// Make the connection unresolvable: `dialect` answers an error.
    pub fn unreachable(&self) {
        *self.unreachable.lock().unwrap() = true;
    }

    /// Queue the answers, in statement order.
    pub fn reply(&self, replies: impl IntoIterator<Item = Reply>) {
        self.replies.lock().unwrap().extend(replies);
    }

    /// Every statement sent so far.
    pub fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// The SQL of every statement sent so far.
    pub fn statements(&self) -> Vec<String> {
        self.sent().into_iter().map(|sent| sent.sql).collect()
    }

    /// Replies not consumed yet.
    pub fn pending(&self) -> usize {
        self.replies.lock().unwrap().len()
    }

    fn next(&self, sql: &str, params: &[SqlValue], columns: Option<&[Column]>) -> Reply {
        self.sent.lock().unwrap().push(Sent {
            sql: sql.to_string(),
            params: params.to_vec(),
            columns: columns.map(<[Column]>::to_vec),
        });
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("no reply queued for: {sql}"))
    }
}

impl Db for FakeDb {
    fn dialect(&self) -> Result<Dialect, StoreError> {
        if *self.unreachable.lock().unwrap() {
            return Err(StoreError::new("no connection"));
        }
        Ok(self.dialect)
    }

    fn select<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
        columns: &'a [Column],
    ) -> BoxFuture<'a, Result<Vec<Vec<SqlValue>>, StoreError>> {
        let reply = self.next(sql, params, Some(columns));
        Box::pin(async move {
            match reply {
                Reply::Rows(rows) => Ok(rows),
                Reply::Fail(message) => Err(StoreError::new(message)),
                Reply::Affected(_) => panic!("a select got an affected-rows reply: {sql}"),
            }
        })
    }

    fn execute<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> BoxFuture<'a, Result<u64, StoreError>> {
        let reply = self.next(sql, params, None);
        Box::pin(async move {
            match reply {
                Reply::Affected(count) => Ok(count),
                Reply::Fail(message) => Err(StoreError::new(message)),
                Reply::Rows(_) => panic!("an execute got a rows reply: {sql}"),
            }
        })
    }
}

/// Users by id; an id it does not hold is a missing user. `fail` makes every lookup an error.
#[derive(Default)]
pub struct FakeUsers {
    users: Mutex<HashMap<String, Arc<User>>>,
    fail: Mutex<bool>,
    lookups: Mutex<Vec<String>>,
}

impl FakeUsers {
    pub fn with(ids: &[i64]) -> Arc<Self> {
        let users = Self::default();
        for id in ids {
            users
                .users
                .lock()
                .unwrap()
                .insert(id.to_string(), Arc::new(User { id: *id }));
        }
        Arc::new(users)
    }

    pub fn fail(&self) {
        *self.fail.lock().unwrap() = true;
    }

    /// Find the user with `id` under `loader_id` as well.
    pub fn alias(&self, loader_id: &str, id: i64) {
        self.users
            .lock()
            .unwrap()
            .insert(loader_id.to_string(), Arc::new(User { id }));
    }

    pub fn lookups(&self) -> Vec<String> {
        self.lookups.lock().unwrap().clone()
    }
}

impl UserLoader<User> for FakeUsers {
    fn find<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Arc<User>>, StoreError>> {
        self.lookups.lock().unwrap().push(id.to_string());
        let found = if *self.fail.lock().unwrap() {
            Err(StoreError::new("the users table is gone"))
        } else {
            Ok(self.users.lock().unwrap().get(id).cloned())
        };
        Box::pin(async move { found })
    }
}

pub fn int(value: i64) -> SqlValue {
    SqlValue::Int(value)
}

pub fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_string())
}
