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
use crate::registry::Registry;
use crate::surface::Caller;
use crate::tool::{default_tools, tool_schema};

/// Warn once at boot naming each capability, listed as a tool or not, that is on `agent` only
/// because it keeps the default `surfaces()`, which is every surface the crate compiles. Turning
/// the feature on, here or in any crate of the build since Cargo merges features, puts such a
/// capability on the app's assistant with no change to it.
pub(crate) fn warn_default_tools<U>(registry: &Registry<U>) {
    let names = default_tools(registry, Caller::Agent);
    if !names.is_empty() {
        tracing::warn!(
            surface = "agent",
            capabilities = names.join(", ").as_str(),
            "capabilities: these capabilities are on `agent`, as tools a tool call can run, \
             because they keep the default `surfaces()`, which includes `agent` with the \
             `agent` feature; return the surfaces each one should have from `surfaces()`, or \
             leave `agent` out of `CAPABILITIES_SURFACES`"
        );
    }
}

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
    /// a model that retries a call with the same key runs `run` once. A model often leaves that
    /// optional field out, so for a mutating tool prefer
    /// [`call_tool_with_key`](Self::call_tool_with_key) with the tool call's own id.
    pub async fn call_tool(
        &self,
        user: Arc<U>,
        name: &str,
        arguments: Value,
    ) -> Result<Invoked, Failure> {
        self.call_tool_with_key(user, name, arguments, None).await
    }

    /// [`call_tool`](Self::call_tool) under the app's own idempotency key, such as the
    /// Messages API `tool_use.id`. An app that replays a tool call after a crash or timeout, or
    /// sees the model send the same call again, then runs a mutating capability once and gets
    /// the stored answer back. The key wins over an `idempotency_key` in `arguments`, which is
    /// still removed before validation; `None`, or an empty key, falls back to that field. A
    /// key outside `^[A-Za-z0-9._:-]{1,128}$` fails validation.
    pub async fn call_tool_with_key(
        &self,
        user: Arc<U>,
        name: &str,
        arguments: Value,
        idempotency_key: Option<&str>,
    ) -> Result<Invoked, Failure> {
        self.invoke_value(name, user, Caller::Agent, arguments, idempotency_key)
            .await
    }
}
