//! Capability registry and the v1 capability API for Laravel for Rust apps.
//!
//! A capability is one product operation, defined once with a name, a description, typed input
//! and output, `authorize` and a single `run`. Every entry point — the HTTP API through
//! [`Api::handle`] and in-process calls through [`CapabilityBus::invoke`] — runs the same
//! pipeline: look up, surface check, idempotency key, schema validation, deserialize, authorize,
//! idempotency claim, run, output validation, store, audit line, envelope. A surface or
//! `authorize` deny is audited too, as in PHP.

use std::future::Future;
use std::pin::Pin;

#[cfg(feature = "agent")]
mod agent;
mod api;
mod auth;
pub mod bridge;
mod bus;
mod capability;
mod config;
mod console;
mod error;
mod idempotency;
mod in_memory;
mod job;
#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
mod laravel_db;
#[cfg(feature = "mcp")]
mod mcp;
mod provider;
mod registry;
mod schema;
pub mod sql;
mod surface;
#[cfg(any(feature = "mcp", feature = "agent"))]
mod tool;

#[cfg(feature = "agent")]
pub use agent::ToolDefinition;
pub use api::{API_VERSION, Api, ApiRequest, ApiResponse};
pub use auth::{InMemoryTokenResolver, ResolvedToken, TokenResolver, hash_token};
pub use bus::{CapabilityBus, DispatchError, Invoked};
pub use capability::{Actor, Capability, Decision, Invocation};
pub use config::CapabilitiesConfig;
pub use error::{BootError, DomainError, ErrorCode, Failure, StoreError, Violation};
pub use idempotency::{
    Claim, IdempotencyIdentity, IdempotencyRow, IdempotencyStore, InMemoryIdempotencyStore,
    StoredOutcome,
};
pub use job::{CapabilityJob, JobError, JobInvoker, JobQueue};
#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
pub use laravel_db::LaravelDb;
pub use provider::{CapabilitiesServiceProvider, Mount};
pub use registry::{CapabilityEntry, Registry, RegistryBuilder, RegistryConfig};
pub use surface::{Caller, Surfaces};

/// A boxed, sendable future, the return type of the object-safe store and resolver traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
// `migrations()`: the `capability_tokens` and `capability_idempotency` migrations. The provider
// adds them to the app's; `migrate` runs them together, in filename order.
laravel::db::migrations!(pub fn migrations = "database/migrations");

/// What a capability definition needs in scope.
pub mod prelude {
    pub use crate::capability::{Actor, Capability, Decision, Invocation};
    pub use crate::error::{DomainError, Violation};
    pub use crate::surface::{Caller, Surfaces};
    pub use schemars::JsonSchema;
    pub use serde::{Deserialize, Serialize};
    pub use uuid::Uuid;
}
