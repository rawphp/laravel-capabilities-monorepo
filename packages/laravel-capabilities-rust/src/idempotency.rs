//! Idempotency: the store contract, its rows, and the in-memory store.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::BoxFuture;
use crate::error::{Failure, StoreError};

/// What scopes a key: the actor, the capability and the key. The caller is not part of it, so
/// the same user replays across surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyIdentity {
    actor_type: String,
    actor_id: String,
    capability: String,
    key: String,
}

impl IdempotencyIdentity {
    pub fn new(
        actor_type: impl Into<String>,
        actor_id: impl Into<String>,
        capability: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        Self {
            actor_type: actor_type.into(),
            actor_id: actor_id.into(),
            capability: capability.into(),
            key: key.into(),
        }
    }

    pub fn actor_type(&self) -> &str {
        &self.actor_type
    }

    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    pub fn capability(&self) -> &str {
        &self.capability
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

/// The outcome a completed row replays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", content = "value", rename_all = "snake_case")]
pub enum StoredOutcome {
    Success(Value),
    Failure(Failure),
}

/// A row the store holds for an identity.
#[derive(Debug, Clone, PartialEq)]
pub enum IdempotencyRow {
    /// Claimed and not completed: running now, or crashed mid-run. Never replaced.
    Processing,
    /// Completed with this request hash and outcome.
    Completed {
        request_hash: String,
        outcome: StoredOutcome,
    },
}

/// What a claim got.
#[derive(Debug, Clone, PartialEq)]
pub enum Claim {
    /// This call owns the key and must complete it.
    Claimed,
    /// Another call holds the key; this is its row.
    Lost(IdempotencyRow),
}

/// Where idempotency rows live. A production store must make `claim` atomic.
pub trait IdempotencyStore: Send + Sync {
    /// Insert a processing row, or replace a completed row whose expiry has passed. Otherwise
    /// return the row that holds the key.
    fn claim<'a>(
        &'a self,
        identity: &'a IdempotencyIdentity,
        request_hash: &'a str,
    ) -> BoxFuture<'a, Result<Claim, StoreError>>;

    /// Store the outcome; the row replays until `ttl` has passed.
    fn complete<'a>(
        &'a self,
        identity: &'a IdempotencyIdentity,
        request_hash: &'a str,
        outcome: &'a StoredOutcome,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Remove completed rows whose expiry has passed. Returns how many it removed.
    fn prune(&self) -> BoxFuture<'_, Result<usize, StoreError>>;
}

type Clock = Box<dyn Fn() -> SystemTime + Send + Sync>;

struct Stored {
    row: IdempotencyRow,
    expires: Option<SystemTime>,
}

impl Stored {
    /// A completed row whose expiry has passed. A processing row never expires.
    fn expired(&self, now: SystemTime) -> bool {
        matches!(self.expires, Some(expires) if expires <= now)
    }
}

/// An idempotency store in memory, for tests and single-process apps.
pub struct InMemoryIdempotencyStore {
    rows: Mutex<HashMap<IdempotencyIdentity, Stored>>,
    clock: Clock,
}

impl Default for InMemoryIdempotencyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryIdempotencyStore {
    /// A store on the system clock.
    pub fn new() -> Self {
        Self::with_clock(SystemTime::now)
    }

    /// A store on the given clock.
    pub fn with_clock(clock: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        Self {
            rows: Mutex::new(HashMap::new()),
            clock: Box::new(clock),
        }
    }

    /// The row an identity holds, if any.
    pub fn row(&self, identity: &IdempotencyIdentity) -> Option<IdempotencyRow> {
        self.lock().get(identity).map(|stored| stored.row.clone())
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<IdempotencyIdentity, Stored>> {
        self.rows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl IdempotencyStore for InMemoryIdempotencyStore {
    fn claim<'a>(
        &'a self,
        identity: &'a IdempotencyIdentity,
        _request_hash: &'a str,
    ) -> BoxFuture<'a, Result<Claim, StoreError>> {
        let now = (self.clock)();
        let mut rows = self.lock();
        let claim = match rows.get(identity) {
            Some(stored) if !stored.expired(now) => Claim::Lost(stored.row.clone()),
            _ => {
                rows.insert(
                    identity.clone(),
                    Stored {
                        row: IdempotencyRow::Processing,
                        expires: None,
                    },
                );
                Claim::Claimed
            }
        };
        Box::pin(async move { Ok(claim) })
    }

    fn complete<'a>(
        &'a self,
        identity: &'a IdempotencyIdentity,
        request_hash: &'a str,
        outcome: &'a StoredOutcome,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let expires = (self.clock)() + ttl;
        self.lock().insert(
            identity.clone(),
            Stored {
                row: IdempotencyRow::Completed {
                    request_hash: request_hash.to_string(),
                    outcome: outcome.clone(),
                },
                expires: Some(expires),
            },
        );
        Box::pin(async { Ok(()) })
    }

    fn prune(&self) -> BoxFuture<'_, Result<usize, StoreError>> {
        let now = (self.clock)();
        let mut rows = self.lock();
        let before = rows.len();
        rows.retain(|_, stored| !stored.expired(now));
        let removed = before - rows.len();
        Box::pin(async move { Ok(removed) })
    }
}
