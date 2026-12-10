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
use crate::error::BootError;
use crate::idempotency::{IdempotencyStore, InMemoryIdempotencyStore};
use crate::registry::{Registry, RegistryBuilder, RegistryConfig};

/// Registers capabilities for a Laravel for Rust app and serves them as the v1 capability API.
///
/// `add` is the one registration path. The app passes the provider to
/// `Application::with_providers`; its `register` hook adds the nine routes to the `api` group
/// when the `http` or `cli` surface is on, and its `boot` hook fails on a bad config or
/// capability. Idempotency rows live in this process's memory unless the app passes its own
/// store, and `mount` logs a warning when it does not: a retry that reaches another server or a
/// restarted one runs the capability again. Tokens are resolved by
/// [`in_memory_tokens`](Self::in_memory_tokens), where the app issues them, unless the app passes
/// its own resolver.
pub struct CapabilitiesServiceProvider<U> {
    builder: RegistryBuilder<U>,
    memory_tokens: Arc<InMemoryTokenResolver<U>>,
    tokens: Option<Arc<dyn TokenResolver<U>>>,
    idempotency: Option<Arc<dyn IdempotencyStore>>,
    boot_error: Mutex<Option<BootError>>,
}

impl<U> Default for CapabilitiesServiceProvider<U> {
    fn default() -> Self {
        Self {
            builder: RegistryBuilder::default(),
            memory_tokens: Arc::new(InMemoryTokenResolver::new()),
            tokens: None,
            idempotency: None,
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
    pub fn tokens(mut self, tokens: Arc<dyn TokenResolver<U>>) -> Self {
        self.tokens = Some(tokens);
        self
    }

    /// Keep idempotency rows in `store` instead of in memory.
    pub fn idempotency(mut self, store: Arc<dyn IdempotencyStore>) -> Self {
        self.idempotency = Some(store);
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
        let bus = CapabilityBus::new(registry, store);
        let prefix = bridge::normalize_prefix(&config.prefix);
        let api = Arc::new(Api::new(bus.clone(), tokens).with_prefix(&prefix));
        Ok(Mount {
            routes: bridge::routes(&prefix, surfaces),
            api,
            bus,
        })
    }

    /// Mount for `config` and add its routes to the `api` group. Without the `http` or `cli`
    /// surface no route file is added.
    pub fn install(
        &self,
        config: &CapabilitiesConfig,
        routing: &mut Routing,
    ) -> Result<(), BootError> {
        let mount = self.mount(config)?;
        if !mount.routes.is_empty() {
            routing.api(move |router| mount.register(router));
        }
        Ok(())
    }

    /// Install for the app's `capabilities` section, or the defaults when it has none. An error
    /// registers nothing and is kept for [`boot_result`](Self::boot_result).
    pub fn register_routes(&self, config: &Config, routing: &mut Routing) {
        let section = config
            .get::<CapabilitiesConfig>()
            .cloned()
            .unwrap_or_default();
        let result = self.install(&section, routing);
        *self.boot_error.lock().unwrap() = result.err();
    }

    /// What the `boot` hook answers: the error `register_routes` kept, if any.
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
        let config = app.config().clone();
        self.register_routes(&config, app.routing());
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

    /// Add the routes to `router`.
    pub fn register(&self, router: &mut Router) {
        bridge::register(router, &self.api, &self.routes);
    }
}
