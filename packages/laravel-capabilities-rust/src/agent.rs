//! The `agent` surface: the catalog as LLM tool definitions, and a tool call run through the
//! pipeline as [`Caller::Agent`]. The crate holds no LLM client. An app's assistant gives
//! [`CapabilityBus::tools`] to its model and passes each tool call back to
//! [`CapabilityBus::call_tool`].

use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

use crate::bus::{CapabilityBus, Invoked};
use crate::capability::Actor;
use crate::error::Failure;
use crate::surface::Caller;
use crate::tool::tool_schema;

/// One capability as an LLM tool. It serializes as an entry of the Anthropic Messages API
/// `tools` array: `{"name", "description", "input_schema"}`, the input schema being the
/// capability's JSON Schema (draft 2020-12, of type `object`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ToolDefinition {
    /// The capability's name, which [`CapabilityBus::call_tool`] takes back.
    pub name: String,
    /// The capability's description.
    pub description: String,
    /// The capability's input schema. A mutating capability's gains an optional
    /// `idempotency_key` string.
    pub input_schema: Value,
}

impl<U: Actor> CapabilityBus<U> {
    /// The tool definitions of every capability whose effective surfaces include `agent`, in
    /// registration order. A capability whose input is not a JSON object (`()`, a list, a
    /// string) is left out, because a tool's input schema must be an object; `call_tool` still
    /// runs it by name.
    ///
    /// Listing does not run `authorize`: the call does. `user` is reserved for filtering the
    /// list per user and is not read yet.
    pub fn tools(&self, user: Arc<U>) -> Vec<ToolDefinition> {
        let _reserved = user;
        self.registry()
            .entries()
            .filter_map(|entry| {
                let schema = tool_schema(entry, Caller::Agent)?;
                Some(ToolDefinition {
                    name: entry.name().to_string(),
                    description: entry.description().to_string(),
                    input_schema: Value::Object(schema),
                })
            })
            .collect()
    }

    /// Run a tool call through the full pipeline as [`Caller::Agent`]: surface check, schema
    /// validation, `authorize`, idempotency, `run`, output validation and the audit line. A
    /// string `idempotency_key` in `arguments` is the key and is removed before validation, so
    /// a model that retries a call with the same key runs `run` once.
    pub async fn call_tool(
        &self,
        user: Arc<U>,
        name: &str,
        arguments: Value,
    ) -> Result<Invoked, Failure> {
        self.invoke_value(name, user, Caller::Agent, arguments, None)
            .await
    }
}
