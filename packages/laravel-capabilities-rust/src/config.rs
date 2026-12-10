//! The `capabilities` config section: the four settings an app sets through its env.

use laravel::config::Section;

use crate::registry::RegistryConfig;

/// The prefix, surfaces, output validation and idempotency TTL of the capability API.
#[derive(Debug, Clone, Section)]
pub struct CapabilitiesConfig {
    /// The path under the app's `api` prefix that every route lives under.
    #[env("CAPABILITIES_PREFIX", default = "capabilities")]
    pub prefix: String,
    /// The surfaces enabled for every capability. Without `http` and `cli` no route is served.
    /// The env reads a blank, `null` or `(empty)` value as unset, which is the default; to serve
    /// no routes, name only surfaces that serve none, such as `artisan`.
    #[env(
        "CAPABILITIES_SURFACES",
        separator = ",",
        default = vec!["http".to_owned(), "cli".to_owned(), "artisan".to_owned()]
    )]
    pub surfaces: Vec<String>,
    /// Check each `run` output against its schema.
    #[env("CAPABILITIES_VALIDATE_OUTPUT", default = true)]
    pub validate_output: bool,
    /// How long a completed idempotency row replays.
    #[env("CAPABILITIES_IDEMPOTENCY_TTL_HOURS", default = 24)]
    pub idempotency_ttl_hours: u32,
}

impl CapabilitiesConfig {
    /// The settings the registry boots with.
    pub fn registry_config(&self) -> RegistryConfig {
        RegistryConfig {
            surfaces: self.surfaces.clone(),
            validate_output: self.validate_output,
            idempotency_ttl_hours: u64::from(self.idempotency_ttl_hours),
        }
    }
}
