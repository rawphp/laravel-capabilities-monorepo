//! Bearer tokens: the resolver contract and the in-memory resolver, which keeps only token
//! hashes and derives the caller from the row.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::BoxFuture;
use crate::error::StoreError;
use crate::in_memory::{Clock, lock};
use crate::schema::hex;
use crate::surface::Caller;

/// A resolved token: the user it belongs to and the caller its row names.
pub type ResolvedToken<U> = (Arc<U>, Caller);

/// Turns a bearer token into the user it belongs to and the caller its row names. `Ok(None)`
/// is an unknown, revoked or expired token, or a row whose caller is not `cli` or `http` (or
/// `mcp` with the `mcp` feature). Which transport a resolved caller may use is the caller's
/// check: the HTTP API refuses an `mcp` token and the MCP server anything else.
///
/// `resolve` must be a read with no side effects. Every request resolves its token once; the HTTP
/// invoke route does so before it reads the body.
pub trait TokenResolver<U>: Send + Sync {
    fn resolve<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ResolvedToken<U>>, StoreError>>;
}

/// The token in an `Authorization` header: the `Bearer` scheme in any case, whitespace, then
/// the token, trimmed. `None` for another scheme or an empty token. The HTTP API and the MCP
/// server both read the header with it.
pub(crate) fn bearer(header: &str) -> Option<&str> {
    let (scheme, token) = header.trim().split_once(char::is_whitespace)?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// SHA-256 hex of a token, the form a token store keeps.
pub fn hash_token(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

struct TokenRow<U> {
    user: Arc<U>,
    caller: String,
    expires: Option<SystemTime>,
}

/// A token store in memory, for tests and single-process apps.
pub struct InMemoryTokenResolver<U> {
    rows: Mutex<HashMap<String, TokenRow<U>>>,
    clock: Clock,
}

impl<U> Default for InMemoryTokenResolver<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> InMemoryTokenResolver<U> {
    /// A resolver on the system clock.
    pub fn new() -> Self {
        Self::with_clock(SystemTime::now)
    }

    /// A resolver on the given clock.
    pub fn with_clock(clock: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        Self {
            rows: Mutex::new(HashMap::new()),
            clock: Box::new(clock),
        }
    }

    /// Issue a token for `user` whose row names `caller`, expiring at `expires` if given.
    /// Returns the plain token, 64 lowercase hex characters; only its hash is kept.
    pub fn issue(&self, user: Arc<U>, caller: &str, expires: Option<SystemTime>) -> String {
        let token = hex(&rand::random::<[u8; 32]>());
        self.lock().insert(
            hash_token(&token),
            TokenRow {
                user,
                caller: caller.to_string(),
                expires,
            },
        );
        token
    }

    /// Revoke a token. An unknown token is a no-op.
    pub fn revoke(&self, token: &str) {
        self.lock().remove(&hash_token(token));
    }

    /// The stored hashes.
    pub fn token_hashes(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, TokenRow<U>>> {
        lock(&self.rows)
    }
}

impl<U: Send + Sync + 'static> TokenResolver<U> for InMemoryTokenResolver<U> {
    fn resolve<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ResolvedToken<U>>, StoreError>> {
        let now = (self.clock)();
        let resolved = self.lock().get(&hash_token(token)).and_then(|row| {
            if matches!(row.expires, Some(expires) if expires <= now) {
                return None;
            }
            Caller::from_token_value(&row.caller).map(|caller| (row.user.clone(), caller))
        });
        Box::pin(async move { Ok(resolved) })
    }
}
