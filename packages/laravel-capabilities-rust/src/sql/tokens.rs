//! Tokens on the `capability_tokens` table: the resolver the HTTP API reads and the admin the
//! `capabilities:token` command writes with. Only a token's SHA-256 hash is stored.

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use rand::TryRngCore;
use rand::rngs::OsRng;

use super::{Clock, Column, Db, Row, SqlValue, UserLoader, unix_seconds};
use crate::BoxFuture;
use crate::auth::{ResolvedToken, TokenResolver, hash_token};
use crate::error::StoreError;
use crate::schema::hex;
use crate::surface::Caller;

const TABLE: &str = super::tables::TOKENS;

const RESOLVE: &str =
    "SELECT user_id, caller, expires_at FROM capability_tokens WHERE token_hash = ?";
const ISSUE: &str = "INSERT INTO capability_tokens (user_id, name, caller, token_hash, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?)";
const ISSUED_ID: &str = "SELECT id FROM capability_tokens WHERE token_hash = ?";
const REVOKE: &str = "DELETE FROM capability_tokens WHERE id = ?";

use super::tables::{NAME_WIDTH, USER_ID_WIDTH};

/// Resolves bearer tokens against `capability_tokens`. `Ok(None)` for an unknown token, a row
/// whose `expires_at` has passed, a caller other than `cli` or `http` (or `mcp` with the `mcp`
/// feature), or a user the
/// [`UserLoader`] cannot find.
pub struct SqlTokenResolver<U> {
    db: Arc<dyn Db>,
    users: Arc<dyn UserLoader<U>>,
    clock: Clock,
}

impl<U> SqlTokenResolver<U> {
    /// A resolver on `db` and `users`, on the system clock.
    pub fn new(db: Arc<dyn Db>, users: Arc<dyn UserLoader<U>>) -> Self {
        Self {
            db,
            users,
            clock: Box::new(SystemTime::now),
        }
    }

    /// The same resolver on the given clock.
    pub fn with_clock(mut self, clock: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    async fn find(&self, token: &str) -> Result<Option<ResolvedToken<U>>, StoreError> {
        let sql = self.db.dialect()?.placeholders(RESOLVE);
        let rows = self
            .db
            .select(
                &sql,
                &[SqlValue::Text(hash_token(token))],
                &[Column::Text, Column::Text, Column::Int],
            )
            .await?;
        let Some(values) = rows.first() else {
            return Ok(None);
        };
        let row = Row::new(TABLE, values);
        let user_id = row.text(0, "user_id")?;
        let caller = row.text(1, "caller")?;
        let expires_at = row.optional_int(2, "expires_at")?;
        if matches!(expires_at, Some(at) if at <= unix_seconds(&self.clock)) {
            return Ok(None);
        }
        let Some(caller) = Caller::from_token_value(caller) else {
            return Ok(None);
        };
        Ok(self.users.find(user_id).await?.map(|user| (user, caller)))
    }
}

impl<U: Send + Sync + 'static> TokenResolver<U> for SqlTokenResolver<U> {
    fn resolve<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ResolvedToken<U>>, StoreError>> {
        Box::pin(self.find(token))
    }
}

/// A token just issued. `token` is the plain token, shown once; the table keeps its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedToken {
    pub id: i64,
    pub token: String,
    /// Unix seconds, or `None` for a token that never expires.
    pub expires_at: Option<i64>,
}

/// Why a token was not issued or revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    InvalidCaller(String),
    InvalidExpiry(String),
    InvalidName,
    UnknownUser(String),
    NotFound(i64),
    Random(String),
    Store(StoreError),
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenError::InvalidCaller(caller) => {
                write!(
                    f,
                    "A token's caller must be {}, not \"{caller}\".",
                    Caller::TOKEN_CALLERS
                )
            }
            TokenError::InvalidExpiry(expiry) => write!(
                f,
                "The expiry must be a whole number of days or hours, such as 90d or 12h, not \"{expiry}\"."
            ),
            TokenError::InvalidName => {
                write!(f, "A token needs a name of 1 to {NAME_WIDTH} characters.")
            }
            TokenError::UnknownUser(id) => write!(f, "No user has the id \"{id}\"."),
            TokenError::NotFound(id) => write!(f, "No token has the id {id}."),
            TokenError::Random(error) => write!(
                f,
                "The operating system could not supply random bytes: {error}"
            ),
            TokenError::Store(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for TokenError {}

impl From<StoreError> for TokenError {
    fn from(error: StoreError) -> Self {
        TokenError::Store(error)
    }
}

/// Seconds in an expiry such as `90d` or `12h`: a positive whole number of days or hours.
pub fn parse_expiry(expiry: &str) -> Result<i64, TokenError> {
    let invalid = || TokenError::InvalidExpiry(expiry.to_string());
    let (count, unit) = match expiry.strip_suffix('d') {
        Some(count) => (count, 86_400),
        None => (expiry.strip_suffix('h').ok_or_else(invalid)?, 3_600),
    };
    if count.is_empty() || !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    count
        .parse::<i64>()
        .ok()
        .filter(|count| *count > 0)
        .and_then(|count| count.checked_mul(unit))
        .ok_or_else(invalid)
}

type Random = Box<dyn Fn() -> Result<[u8; 32], String> + Send + Sync>;

/// Issues and revokes rows of `capability_tokens`.
pub struct SqlTokens<U> {
    db: Arc<dyn Db>,
    users: Arc<dyn UserLoader<U>>,
    clock: Clock,
    random: Random,
}

impl<U> SqlTokens<U> {
    /// The token admin on `db` and `users`, on the system clock, drawing tokens from the
    /// operating system's CSPRNG.
    pub fn new(db: Arc<dyn Db>, users: Arc<dyn UserLoader<U>>) -> Self {
        Self {
            db,
            users,
            clock: Box::new(SystemTime::now),
            random: Box::new(os_random),
        }
    }

    /// The same admin on the given clock.
    pub fn with_clock(mut self, clock: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// The same admin drawing its 32 token bytes from `random`.
    pub fn with_random(
        mut self,
        random: impl Fn() -> Result<[u8; 32], String> + Send + Sync + 'static,
    ) -> Self {
        self.random = Box::new(random);
        self
    }

    /// Issue a token for user `user_id`, named `name`, whose row names `caller` (`cli` or
    /// `http`, or `mcp` with the `mcp` feature), expiring after `expires` (`90d`, `12h`) or never. Nothing is written unless
    /// every argument is valid and the user exists.
    pub async fn issue(
        &self,
        user_id: &str,
        name: &str,
        caller: &str,
        expires: Option<&str>,
    ) -> Result<IssuedToken, TokenError> {
        if Caller::from_token_value(caller).is_none() {
            return Err(TokenError::InvalidCaller(caller.to_string()));
        }
        if name.trim().is_empty() || name.chars().count() > NAME_WIDTH {
            return Err(TokenError::InvalidName);
        }
        let unknown_user = || TokenError::UnknownUser(user_id.to_string());
        if user_id.chars().count() > USER_ID_WIDTH {
            return Err(unknown_user());
        }
        let now = unix_seconds(&self.clock);
        let expires_at = match expires {
            None => None,
            Some(expiry) => Some(
                now.checked_add(parse_expiry(expiry)?)
                    .ok_or_else(|| TokenError::InvalidExpiry(expiry.to_string()))?,
            ),
        };
        if self.users.find(user_id).await?.is_none() {
            return Err(unknown_user());
        }
        let token = hex(&(self.random)().map_err(TokenError::Random)?);
        let hash = hash_token(&token);
        let dialect = self.db.dialect()?;
        self.db
            .execute(
                &dialect.placeholders(ISSUE),
                &[
                    SqlValue::Text(user_id.to_string()),
                    SqlValue::Text(name.to_string()),
                    SqlValue::Text(caller.to_string()),
                    SqlValue::Text(hash.clone()),
                    expires_at.map_or(SqlValue::Null, SqlValue::Int),
                    SqlValue::Int(now),
                ],
            )
            .await?;
        let rows = self
            .db
            .select(
                &dialect.placeholders(ISSUED_ID),
                &[SqlValue::Text(hash)],
                &[Column::Int],
            )
            .await?;
        let values = rows
            .first()
            .ok_or_else(|| StoreError::new("The token row was not found after its insert."))?;
        let id = Row::new(TABLE, values).int(0, "id")?;
        Ok(IssuedToken {
            id,
            token,
            expires_at,
        })
    }

    /// Delete the token row `id`.
    pub async fn revoke(&self, id: i64) -> Result<(), TokenError> {
        let sql = self.db.dialect()?.placeholders(REVOKE);
        match self.db.execute(&sql, &[SqlValue::Int(id)]).await? {
            0 => Err(TokenError::NotFound(id)),
            _ => Ok(()),
        }
    }
}

/// 32 bytes from the operating system's CSPRNG.
fn os_random() -> Result<[u8; 32], String> {
    let mut bytes = [0u8; 32];
    let filled = OsRng.try_fill_bytes(&mut bytes);
    filled.map_err(|error| error.to_string())?;
    Ok(bytes)
}
