//! The service provider: where an app registers its capabilities, and what serves them.

use std::sync::{Arc, Mutex};

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::routing::{Router, Routing};

use crate::api::Api;
use crate::auth::{InMemoryTokenResolver, TokenResolver};
use crate::bridge::{self, BridgeRoute};
use crate::bus::CapabilityBus;
use crate::capability::{Actor, Capability};
use crate::config::CapabilitiesConfig;
use crate::console::{
    Backend, ListCommand, ProviderBackend, PruneCommand, RunCommand, SqlTables, TokenCommand,
};
use crate::error::BootError;
use crate::idempotency::{IdempotencyStore, InMemoryIdempotencyStore};
use crate::job::{JobInvoker, LaravelQueue};
#[cfg(feature = "mcp")]
use crate::mcp::McpServer;
use crate::registry::{Registry, RegistryBuilder, RegistryConfig};
use crate::sql::{Db, SqlIdempotencyStore, SqlTokenResolver, UserLoader};

/// Registers capabilities for a Laravel for Rust app and serves them as the v1 capability API.
///
/// `add` is the one registration path. The app passes the provider to
/// `Application::with_providers`; its `register` hook adds the nine routes to the `api` group
/// when the `http` or `cli` surface is on, and with the `mcp` feature the MCP endpoint
/// `POST {prefix}/mcp` when the `mcp` surface is on; its `boot` hook fails on a bad config or
/// capability. Idempotency rows live in this process's memory unless the app passes its own
/// store, and `mount` logs a warning when it does not (the warning is about idempotency only;
/// the token commands and `capabilities:run` also need [`sql`](Self::sql)): a retry that reaches another server or a
/// restarted one runs the capability again. Tokens are resolved by
/// [`in_memory_tokens`](Self::in_memory_tokens), where the app issues them, unless the app passes
/// its own resolver. [`sql`](Self::sql) puts both on the database.
///
/// `register` also puts the [`CapabilityBus`] in the container, for handlers that invoke a
/// capability in process; registers the `capabilities:token`, `capabilities:list`,
/// `capabilities:run` and `capabilities:prune` commands; schedules `capabilities:prune` daily;
/// and, with the `mysql`, `postgres` or `sqlite` feature, adds the crate's migrations.
pub struct CapabilitiesServiceProvider<U> {
    builder: RegistryBuilder<U>,
    memory_tokens: Arc<InMemoryTokenResolver<U>>,
    tokens: Option<Arc<dyn TokenResolver<U>>>,
    idempotency: Option<Arc<dyn IdempotencyStore>>,
    sql: Option<SqlTables<U>>,
    /// Whether bearer tokens resolve from the `capability_tokens` table: set by `sql`, cleared
    /// by a later `tokens`.
    sql_tokens: bool,
    boot_error: Mutex<Option<BootError>>,
}

impl<U> Default for CapabilitiesServiceProvider<U> {
    fn default() -> Self {
        Self {
            builder: RegistryBuilder::default(),
            memory_tokens: Arc::new(InMemoryTokenResolver::new()),
            tokens: None,
            idempotency: None,
            sql: None,
            sql_tokens: false,
            boot_error: Mutex::new(None),
        }
    }
}

impl<U: Actor> CapabilitiesServiceProvider<U> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a capability.
    #[allow(clippy::should_implement_trait)] // `add` is the registration verb, not `+`.
    pub fn add<C: Capability<U>>(mut self, capability: C) -> Self {
        self.builder = self.builder.add(capability);
        self
    }

    /// The resolver that serves when the app passes none: issue tokens on it.
    pub fn in_memory_tokens(&self) -> &Arc<InMemoryTokenResolver<U>> {
        &self.memory_tokens
    }

    /// Resolve bearer tokens with `tokens` instead of [`in_memory_tokens`](Self::in_memory_tokens).
    /// After [`sql`](Self::sql), `capabilities:token` then refuses to run, since the API no longer
    /// reads the table it writes.
    pub fn tokens(mut self, tokens: Arc<dyn TokenResolver<U>>) -> Self {
        self.tokens = Some(tokens);
        self.sql_tokens = false;
        self
    }

    /// Keep idempotency rows in `store` instead of in memory.
    pub fn idempotency(mut self, store: Arc<dyn IdempotencyStore>) -> Self {
        self.idempotency = Some(store);
        self
    }

    /// Keep tokens and idempotency rows in the `capability_tokens` and `capability_idempotency`
    /// tables on `db`, and find token users and `capabilities:run --user` with `users`. It
    /// replaces any resolver or store passed before it; one passed after it wins.
    pub fn sql(mut self, db: Arc<dyn Db>, users: Arc<dyn UserLoader<U>>) -> Self {
        self.tokens = Some(Arc::new(SqlTokenResolver::new(db.clone(), users.clone())));
        self.idempotency = Some(Arc::new(SqlIdempotencyStore::new(db.clone())));
        self.sql = Some((db, users));
        self.sql_tokens = true;
        self
    }

    /// Boot a registry from the registered capabilities.
    pub fn build(&self, config: &RegistryConfig) -> Result<Registry<U>, BootError> {
        self.builder.clone().build(config)
    }

    /// Boot the registry, bus and API for `config`, and list the routes they serve. An unknown
    /// surface or a bad capability is an error.
    pub fn mount(&self, config: &CapabilitiesConfig) -> Result<Mount<U>, BootError> {
        let registry_config = config.registry_config();
        let registry = self.build(&registry_config)?;
        let surfaces = registry.global_surfaces();
        let store = self.idempotency.clone().unwrap_or_else(|| {
            tracing::warn!(
                "capabilities: idempotency keys live in this process's memory, so a retry that \
                 reaches another server or a restarted one runs the capability again; pass a \
                 shared store with `CapabilitiesServiceProvider::idempotency`"
            );
            Arc::new(InMemoryIdempotencyStore::new())
        });
        let tokens = self
            .tokens
            .clone()
            .unwrap_or_else(|| self.memory_tokens.clone());
        #[cfg(feature = "mcp")]
        crate::mcp::warn_default_tools(&registry);
        #[cfg(feature = "agent")]
        crate::agent::warn_default_tools(&registry);
        let mut bus = CapabilityBus::new(registry, store.clone());
        if self.sql.is_some() {
            bus = bus.with_jobs(Arc::new(LaravelQueue));
        }
        let prefix = bridge::normalize_prefix(&config.prefix);
        #[cfg(feature = "mcp")]
        let mcp = surfaces
            .contains(crate::surface::Surfaces::MCP)
            .then(|| McpServer::new(bus.clone(), tokens.clone(), &prefix));
        let api = Arc::new(Api::new(bus.clone(), tokens).with_prefix(&prefix));
        Ok(Mount {
            routes: bridge::routes(&prefix, surfaces),
            api,
            bus,
            store,
            #[cfg(feature = "mcp")]
            mcp,
        })
    }

    /// Mount for the app's config and register the routes, the bus, the commands, the daily
    /// prune and the migrations. An error registers nothing and is kept for
    /// [`boot_result`](Self::boot_result).
    fn register_app(&self, app: &mut Registrar) {
        let mount = match self.mount(&section(app.config())) {
            Ok(mount) => mount,
            Err(error) => {
                *self.boot_error.lock().unwrap() = Some(error);
                return;
            }
        };
        app.instance(mount.bus.clone());
        if let Some((_, users)) = &self.sql {
            app.instance_as::<dyn JobInvoker>(mount.bus.job_invoker(users.clone()));
        }
        let backend = ProviderBackend::new(
            mount.bus.clone(),
            mount.store.clone(),
            self.sql.clone(),
            self.sql_tokens,
        );
        app.instance_as::<dyn Backend>(Arc::new(backend));
        app.commands()
            .add::<TokenCommand>()
            .add::<ListCommand>()
            .add::<RunCommand>()
            .add::<PruneCommand>();
        app.schedule().command("capabilities:prune").daily();
        #[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
        app.migrations().add(crate::migrations());
        mount.add_routes(app.routing());
        *self.boot_error.lock().unwrap() = None;
    }

    /// What the `boot` hook answers: the error `register` kept, if any.
    pub fn boot_result(&self) -> laravel::Result<()> {
        match self.boot_error.lock().unwrap().clone() {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }
}

impl<U: Actor> ServiceProvider for CapabilitiesServiceProvider<U> {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        self.register_app(app);
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        self.boot_result()
    }
}

/// The API a provider booted and the routes that serve it.
pub struct Mount<U> {
    routes: Vec<BridgeRoute>,
    api: Arc<Api<U>>,
    bus: CapabilityBus<U>,
    store: Arc<dyn IdempotencyStore>,
    /// The MCP endpoint, when the `mcp` surface is on.
    #[cfg(feature = "mcp")]
    mcp: Option<McpServer<U>>,
}

impl<U: Actor> Mount<U> {
    /// The routes, under the configured prefix; empty without the `http` or `cli` surface.
    pub fn routes(&self) -> &[BridgeRoute] {
        &self.routes
    }

    /// The API every route hands its request to.
    pub fn api(&self) -> &Arc<Api<U>> {
        &self.api
    }

    /// The bus behind the API.
    pub fn bus(&self) -> &CapabilityBus<U> {
        &self.bus
    }

    /// Add the routes, and the MCP endpoint when there is one, to `router`.
    fn register(&self, router: &mut Router) {
        bridge::register(router, &self.api, &self.routes);
        #[cfg(feature = "mcp")]
        if let Some(mcp) = &self.mcp {
            mcp.register(router);
        }
    }

    /// Whether there is anything to route: the routes, or the MCP endpoint.
    fn serves_anything(&self) -> bool {
        #[cfg(feature = "mcp")]
        if self.mcp.is_some() {
            return true;
        }
        !self.routes.is_empty()
    }

    /// Add a route file to the `api` group that registers the routes and the MCP endpoint; none
    /// when there is neither.
    fn add_routes(self, routing: &mut Routing) {
        if self.serves_anything() {
            routing.api(move |router| self.register(router));
        }
    }
}

/// The app's `capabilities` config section, or the defaults when it has none.
fn section(config: &Config) -> CapabilitiesConfig {
    config
        .get::<CapabilitiesConfig>()
        .cloned()
        .unwrap_or_default()
}
