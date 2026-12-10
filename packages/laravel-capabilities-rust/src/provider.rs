//! The service provider: where an app registers its capabilities.

use laravel::foundation::ServiceProvider;

use crate::capability::{Actor, Capability};
use crate::error::BootError;
use crate::registry::{Registry, RegistryBuilder, RegistryConfig};

/// Registers capabilities for a Laravel for Rust app. `add` is the one registration path;
/// `build` boots the registry with the same checks as [`RegistryBuilder::build`].
pub struct CapabilitiesServiceProvider<U> {
    builder: RegistryBuilder<U>,
}

impl<U> Default for CapabilitiesServiceProvider<U> {
    fn default() -> Self {
        Self {
            builder: RegistryBuilder::default(),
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

    /// Boot a registry from the registered capabilities.
    pub fn build(&self, config: &RegistryConfig) -> Result<Registry<U>, BootError> {
        self.builder.clone().build(config)
    }
}

// Empty until the next phase 2 issue wires routes and config through it; issue #176 pins
// `laravel-rust =0.3.0` and this stub.
impl<U: Actor> ServiceProvider for CapabilitiesServiceProvider<U> {}
