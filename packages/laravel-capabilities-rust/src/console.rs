//! The Artisan-style commands the provider registers: `capabilities:token`,
//! `capabilities:list`, `capabilities:run` and `capabilities:prune`.
//!
//! The commands are not generic over the app's user type, so each reaches the provider's bus,
//! store and SQL tables through [`Backend`], which the provider puts in the container as
//! `dyn Backend`.

use std::sync::Arc;

use laravel::console::{Console, clap};
use laravel::container::Inject;
use serde_json::Value;

use crate::BoxFuture;
use crate::bus::CapabilityBus;
use crate::capability::Actor;
use crate::error::{Failure, StoreError};
use crate::idempotency::IdempotencyStore;
use crate::sql::{Db, IssuedToken, SqlTokens, TokenError, UserLoader};
use crate::surface::Caller;

/// The error a token command, or `capabilities:run`, gives when the app did not call
/// `CapabilitiesServiceProvider::sql`: they need its token table or its user loader.
pub(crate) const NO_SQL: &str = "This app has no token table or user loader: pass them with \
     `CapabilitiesServiceProvider::sql(db, users)`.";

pub(crate) const CUSTOM_TOKENS: &str = "This app resolves bearer tokens with the resolver passed \
     to `CapabilitiesServiceProvider::tokens`, not the `capability_tokens` table, so a token \
     written here would never authenticate: issue and revoke tokens through that resolver.";

/// The database and user loader an app passes with `CapabilitiesServiceProvider::sql`.
pub(crate) type SqlTables<U> = (Arc<dyn Db>, Arc<dyn UserLoader<U>>);

/// Why `capabilities:run` did not reach the bus.
pub(crate) enum RunError {
    /// The command cannot run as written: a message for stderr, exit 1.
    Setup(String),
    /// The bus answered a failure: its code's CLI exit status.
    Failed(Failure),
}

/// The provider's bus, store and tables, for commands that cannot name the user type.
pub(crate) trait Backend: Send + Sync {
    fn issue_token<'a>(
        &'a self,
        user_id: &'a str,
        name: &'a str,
        caller: &'a str,
        expires: Option<&'a str>,
    ) -> BoxFuture<'a, Result<IssuedToken, String>>;

    fn revoke_token(&self, id: i64) -> BoxFuture<'_, Result<(), String>>;

    /// One row per capability: name, effective surfaces, mutates.
    fn list(&self) -> Vec<[String; 3]>;

    fn run<'a>(
        &'a self,
        name: &'a str,
        user_id: &'a str,
        input: Value,
    ) -> BoxFuture<'a, Result<Value, RunError>>;

    fn prune(&self) -> BoxFuture<'_, Result<usize, StoreError>>;
}

/// The [`Backend`] on a provider's bus, the store behind it, and its SQL tables when the app
/// passed them.
pub(crate) struct ProviderBackend<U> {
    bus: CapabilityBus<U>,
    store: Arc<dyn IdempotencyStore>,
    sql: Option<SqlTables<U>>,
    /// Whether the API resolves bearer tokens from the table `capabilities:token` writes.
    sql_tokens: bool,
}

impl<U: Actor> ProviderBackend<U> {
    pub(crate) fn new(
        bus: CapabilityBus<U>,
        store: Arc<dyn IdempotencyStore>,
        sql: Option<SqlTables<U>>,
        sql_tokens: bool,
    ) -> Self {
        Self {
            bus,
            store,
            sql,
            sql_tokens,
        }
    }

    fn tokens(&self) -> Result<SqlTokens<U>, String> {
        let (db, users) = self.sql.clone().ok_or(NO_SQL)?;
        if !self.sql_tokens {
            return Err(CUSTOM_TOKENS.to_string());
        }
        Ok(SqlTokens::new(db, users))
    }

    async fn invoke(&self, name: &str, user_id: &str, input: Value) -> Result<Value, RunError> {
        let (_, users) = self
            .sql
            .as_ref()
            .ok_or_else(|| RunError::Setup(NO_SQL.to_string()))?;
        let user = users
            .find(user_id)
            .await
            .map_err(|error| RunError::Setup(error.to_string()))?
            .ok_or_else(|| RunError::Setup(TokenError::UnknownUser(user_id.into()).to_string()))?;
        self.bus
            .invoke_value(name, user, Caller::Artisan, input, None)
            .await
            .map(|invoked| invoked.data)
            .map_err(RunError::Failed)
    }
}

impl<U: Actor> Backend for ProviderBackend<U> {
    fn issue_token<'a>(
        &'a self,
        user_id: &'a str,
        name: &'a str,
        caller: &'a str,
        expires: Option<&'a str>,
    ) -> BoxFuture<'a, Result<IssuedToken, String>> {
        Box::pin(async move {
            let tokens = self.tokens()?;
            tokens
                .issue(user_id, name, caller, expires)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn revoke_token(&self, id: i64) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let tokens = self.tokens()?;
            tokens.revoke(id).await.map_err(|error| error.to_string())
        })
    }

    fn list(&self) -> Vec<[String; 3]> {
        self.bus
            .registry()
            .entries()
            .map(|entry| {
                [
                    entry.name().to_string(),
                    entry.effective_surfaces().names().join(", "),
                    if entry.mutates() { "yes" } else { "no" }.to_string(),
                ]
            })
            .collect()
    }

    fn run<'a>(
        &'a self,
        name: &'a str,
        user_id: &'a str,
        input: Value,
    ) -> BoxFuture<'a, Result<Value, RunError>> {
        Box::pin(self.invoke(name, user_id, input))
    }

    fn prune(&self) -> BoxFuture<'_, Result<usize, StoreError>> {
        self.store.prune()
    }
}

/// A command's error, as the console prints it.
fn fail(message: impl Into<String>) -> laravel::Error {
    laravel::Error::msg(message.into())
}

/// Issue a token for a user, or revoke one by id.
///
/// The token is printed once, on stdout; the table keeps only its SHA-256 hash.
#[derive(clap::Parser)]
#[command(name = "capabilities:token")]
pub(crate) struct TokenCommand {
    /// The id of the user the token acts as.
    #[arg(required_unless_present = "revoke")]
    user_id: Option<String>,
    /// A name for the token, such as the machine it is for.
    #[arg(long, required_unless_present = "revoke")]
    name: Option<String>,
    #[cfg_attr(
        feature = "mcp",
        doc = "The caller the token authenticates: cli, http or mcp."
    )]
    #[cfg_attr(
        not(feature = "mcp"),
        doc = "The caller the token authenticates: cli or http."
    )]
    #[arg(long, default_value = "cli")]
    caller: String,
    /// When the token expires, such as 90d or 12h. Without it the token never expires.
    #[arg(long)]
    expires: Option<String>,
    /// Revoke the token with this id instead of issuing one.
    #[arg(long, conflicts_with_all = ["user_id", "name", "caller", "expires"])]
    revoke: Option<i64>,
}

#[laravel::console::command]
impl TokenCommand {
    async fn handle(
        self,
        console: &mut Console,
        backend: Inject<dyn Backend>,
    ) -> laravel::Result<()> {
        if let Some(id) = self.revoke {
            backend.revoke_token(id).await.map_err(fail)?;
            console.success(format!("Token {id} revoked."));
            return Ok(());
        }
        // clap requires both unless `--revoke` is present.
        let user_id = self.user_id.unwrap_or_default();
        let name = self.name.unwrap_or_default();
        let issued = backend
            .issue_token(&user_id, &name, &self.caller, self.expires.as_deref())
            .await
            .map_err(fail)?;
        let expiry = match issued.expires_at {
            Some(at) => format!("expires at unix time {at}"),
            None => "never expires".to_string(),
        };
        console.success(format!(
            "Token {} issued for user {user_id} ({}); it {expiry}. It is shown once:",
            issued.id, self.caller
        ));
        console.line(&issued.token);
        Ok(())
    }
}

/// List every registered capability with its effective surfaces and whether it mutates.
#[derive(clap::Parser)]
#[command(name = "capabilities:list")]
pub(crate) struct ListCommand;

#[laravel::console::command]
impl ListCommand {
    async fn handle(self, console: &mut Console, backend: Inject<dyn Backend>) {
        console.table(["Name", "Surfaces", "Mutates"], backend.list());
    }
}

/// Invoke a capability through the bus as a user, on the artisan surface.
///
/// The output data is printed as JSON on stdout. A failure is printed on stderr and sets the
/// exit status of the failure's code, as the Go CLI uses it: 2 invalid input, 3 unauthenticated
/// or forbidden, 4 approval required, 5 a domain error, not found, conflict, invalid output or
/// a capability that is not configured or not supported, 6 rate limited, 1 anything else.
#[derive(clap::Parser)]
#[command(name = "capabilities:run")]
pub(crate) struct RunCommand {
    /// The capability's name.
    name: String,
    /// The id of the user to invoke as.
    #[arg(long)]
    user: String,
    /// The input, as a JSON object.
    #[arg(long)]
    input: String,
}

/// The exit status for input that is not JSON, the same as `validation_failed`.
const INVALID_INPUT: u8 = 2;

#[laravel::console::command]
impl RunCommand {
    async fn handle(
        self,
        console: &mut Console,
        backend: Inject<dyn Backend>,
    ) -> laravel::Result<u8> {
        let input = match serde_json::from_str::<Value>(&self.input) {
            Ok(input) => input,
            Err(error) => {
                console.error(format!("--input is not JSON: {error}"));
                return Ok(INVALID_INPUT);
            }
        };
        let ran = backend.run(&self.name, &self.user, input).await;
        match ran {
            Ok(data) => {
                console.line(data.to_string());
                Ok(0)
            }
            Err(RunError::Setup(message)) => Err(fail(message)),
            Err(RunError::Failed(failure)) => {
                console.error(failure.to_string());
                for violation in &failure.violations {
                    console.error(format!("  {}: {}", violation.field, violation.message));
                }
                Ok(failure.cli_exit())
            }
        }
    }
}

/// Delete expired completed idempotency rows. Scheduled daily by the provider.
#[derive(clap::Parser)]
#[command(name = "capabilities:prune")]
pub(crate) struct PruneCommand;

#[laravel::console::command]
impl PruneCommand {
    async fn handle(
        self,
        console: &mut Console,
        backend: Inject<dyn Backend>,
    ) -> laravel::Result<()> {
        let pruned = backend
            .prune()
            .await
            .map_err(|error| fail(error.to_string()))?;
        console.success(format!("Pruned {pruned} expired idempotency rows."));
        Ok(())
    }
}
