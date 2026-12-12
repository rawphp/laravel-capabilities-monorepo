//! The registry: one entry per capability, checked at boot, and the config it boots with.

use std::fmt;
use std::sync::Arc;

use jsonschema::Validator;
use serde_json::{Map, Value, json};

use crate::capability::{Actor, Capability, ErasedCapability, Typed};
use crate::error::{BootError, Violation};
use crate::schema;
use crate::surface::Surfaces;

/// Names the capability API routes use, so no capability may take them. `mcp` is reserved in
/// every build, so a capability name never depends on a feature.
const RESERVED: [&str; 4] = ["health", "auth", "approvals", "mcp"];

/// What the registry boots with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryConfig {
    /// The surfaces enabled for every capability; by default every surface the crate compiles.
    /// A capability's own surfaces can only narrow this set.
    pub surfaces: Vec<String>,
    /// Check each `run` output against its schema; a mismatch is `output_invalid`.
    pub validate_output: bool,
    /// How long a completed idempotency row replays.
    pub idempotency_ttl_hours: u64,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            surfaces: Surfaces::all_names(),
            validate_output: true,
            idempotency_ttl_hours: 24,
        }
    }
}

/// A capability added to a builder, with its schemas emitted.
struct Pending<U> {
    name: &'static str,
    description: &'static str,
    mutates: bool,
    surfaces: Surfaces,
    input_schema: Value,
    output_schema: Value,
    handler: Arc<dyn ErasedCapability<U>>,
}

impl<U> Clone for Pending<U> {
    fn clone(&self) -> Self {
        Self {
            name: self.name,
            description: self.description,
            mutates: self.mutates,
            surfaces: self.surfaces,
            input_schema: self.input_schema.clone(),
            output_schema: self.output_schema.clone(),
            handler: self.handler.clone(),
        }
    }
}

/// Collects capabilities in registration order. `build` checks them and boots the registry.
pub struct RegistryBuilder<U> {
    pending: Vec<Pending<U>>,
}

impl<U> Clone for RegistryBuilder<U> {
    fn clone(&self) -> Self {
        Self {
            pending: self.pending.clone(),
        }
    }
}

impl<U> Default for RegistryBuilder<U> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
        }
    }
}

impl<U: Actor> RegistryBuilder<U> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a capability. Its schemas are emitted now and compiled at `build`.
    #[allow(clippy::should_implement_trait)] // `add` is the registration verb, not `+`.
    pub fn add<C: Capability<U>>(mut self, capability: C) -> Self {
        self.pending.push(Pending {
            name: C::NAME,
            description: C::DESCRIPTION,
            mutates: C::mutates(),
            surfaces: C::surfaces(),
            input_schema: schema::schema_for::<C::Input>(),
            output_schema: schema::schema_for::<C::Output>(),
            handler: Arc::new(Typed(capability)),
        });
        self
    }

    /// Boot the registry. Fails on an unknown surface in `config`, and on a capability whose
    /// name is malformed, reserved or taken, or whose schema does not compile.
    pub fn build(self, config: &RegistryConfig) -> Result<Registry<U>, BootError> {
        let global = Surfaces::from_names(&config.surfaces)?;
        let mut entries: Vec<CapabilityEntry<U>> = Vec::with_capacity(self.pending.len());
        for pending in self.pending {
            let name = pending.name;
            if !valid_name(name) {
                return Err(BootError::InvalidName(name.to_string()));
            }
            if RESERVED.contains(&name) {
                return Err(BootError::ReservedName(name.to_string()));
            }
            if entries.iter().any(|entry| entry.name == name) {
                return Err(BootError::DuplicateName(name.to_string()));
            }
            let compile = |which: &'static str, schema: &Value| {
                schema::compile(schema).map_err(|message| BootError::InvalidSchema {
                    capability: name.to_string(),
                    schema: which,
                    message,
                })
            };
            let input_validator = compile("input", &pending.input_schema)?;
            let output_validator = compile("output", &pending.output_schema)?;
            entries.push(CapabilityEntry {
                name,
                description: pending.description,
                mutates: pending.mutates,
                surfaces: pending.surfaces,
                effective: pending.surfaces & global,
                input_schema: pending.input_schema,
                output_schema: pending.output_schema,
                input_validator,
                output_validator,
                handler: pending.handler,
            });
        }
        Ok(Registry {
            entries,
            global,
            validate_output: config.validate_output,
            idempotency_ttl_hours: config.idempotency_ttl_hours,
        })
    }
}

/// `[a-z0-9][a-z0-9-]*`
fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// One registered capability.
pub struct CapabilityEntry<U> {
    name: &'static str,
    description: &'static str,
    mutates: bool,
    surfaces: Surfaces,
    effective: Surfaces,
    input_schema: Value,
    output_schema: Value,
    input_validator: Validator,
    output_validator: Validator,
    pub(crate) handler: Arc<dyn ErasedCapability<U>>,
}

impl<U> CapabilityEntry<U> {
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    pub fn mutates(&self) -> bool {
        self.mutates
    }

    /// The surfaces the capability declares.
    pub fn surfaces(&self) -> Surfaces {
        self.surfaces
    }

    /// The declared surfaces within the globally enabled ones.
    pub fn effective_surfaces(&self) -> Surfaces {
        self.effective
    }

    pub fn input_schema(&self) -> &Value {
        &self.input_schema
    }

    pub fn output_schema(&self) -> &Value {
        &self.output_schema
    }

    pub(crate) fn input_violations(&self, input: &Value) -> Vec<Violation> {
        schema::violations(&self.input_validator, input)
    }

    pub(crate) fn output_violations(&self, output: &Value) -> Vec<Violation> {
        schema::violations(&self.output_validator, output)
    }

    /// The catalog row: name, description, effective surfaces and the read-only hints, with
    /// both schemas when asked for.
    pub(crate) fn catalog_row(&self, with_schemas: bool) -> Value {
        let mut row = json!({
            "name": self.name,
            "description": self.description,
            "surfaces": self.effective.names(),
            "readOnly": !self.mutates,
            "idempotent": !self.mutates,
        });
        if with_schemas {
            row["input_schema"] = self.input_schema.clone();
            row["output_schema"] = self.output_schema.clone();
        }
        row
    }
}

/// The booted, immutable set of capabilities.
pub struct Registry<U> {
    entries: Vec<CapabilityEntry<U>>,
    global: Surfaces,
    validate_output: bool,
    idempotency_ttl_hours: u64,
}

impl<U> fmt::Debug for Registry<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field("capabilities", &self.names())
            .field("global_surfaces", &self.global)
            .field("validate_output", &self.validate_output)
            .field("idempotency_ttl_hours", &self.idempotency_ttl_hours)
            .finish()
    }
}

impl<U> Registry<U> {
    /// Capability names in registration order.
    pub fn names(&self) -> Vec<&'static str> {
        self.entries.iter().map(|entry| entry.name).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&CapabilityEntry<U>> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// Every capability in registration order.
    pub fn entries(&self) -> impl Iterator<Item = &CapabilityEntry<U>> {
        self.entries.iter()
    }

    /// The surfaces the config enables.
    pub fn global_surfaces(&self) -> Surfaces {
        self.global
    }

    /// A capability's surfaces within the global set, or `None` when it is not registered.
    pub fn effective_surfaces(&self, name: &str) -> Option<Surfaces> {
        self.get(name).map(CapabilityEntry::effective_surfaces)
    }

    pub fn validate_output(&self) -> bool {
        self.validate_output
    }

    pub fn idempotency_ttl_hours(&self) -> u64 {
        self.idempotency_ttl_hours
    }

    /// `{name: {input_schema, output_schema}}` for every capability.
    pub fn schema_snapshot(&self) -> Map<String, Value> {
        self.entries
            .iter()
            .map(|entry| {
                (
                    entry.name.to_string(),
                    json!({
                        "input_schema": entry.input_schema,
                        "output_schema": entry.output_schema,
                    }),
                )
            })
            .collect()
    }

    /// Check `input` against a capability's input schema.
    pub fn validate_input(&self, name: &str, input: &Value) -> Result<(), Vec<Violation>> {
        let Some(entry) = self.get(name) else {
            return Err(vec![Violation::new(
                schema::ROOT,
                format!("Unknown capability \"{name}\"."),
            )]);
        };
        let violations = entry.input_violations(input);
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }
}
