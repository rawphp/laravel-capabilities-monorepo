//! A capability as a tool, shared by the MCP server and the `agent` surface.

use serde_json::{Map, Value, json};

use crate::registry::{CapabilityEntry, Registry};
use crate::surface::{Caller, Surfaces};

/// The key pattern the bus accepts, as a tool's `idempotency_key` property advertises it.
const KEY_PATTERN: &str = "^[A-Za-z0-9._:-]{1,128}$";

/// The input schema of a capability as a tool for `caller`, or `None` when it is no tool: its
/// effective surfaces do not allow `caller`, or its input is not a JSON object. MCP and the
/// Anthropic Messages API both require a tool's input schema to be of type `object`. A mutating
/// capability's schema gains an optional `idempotency_key` string, which the bus reads from the
/// input as the key.
pub(crate) fn tool_schema<U>(
    entry: &CapabilityEntry<U>,
    caller: Caller,
) -> Option<Map<String, Value>> {
    let mut schema = match entry.input_schema() {
        Value::Object(schema)
            if entry.effective_surfaces().allows(caller)
                && schema.get("type") == Some(&json!("object")) =>
        {
            schema.clone()
        }
        _ => return None,
    };
    if entry.mutates() {
        let properties = schema
            .entry("properties")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(properties) = properties {
            properties.insert(
                "idempotency_key".into(),
                json!({ "type": "string", "pattern": KEY_PATTERN }),
            );
        }
    }
    Some(schema)
}

/// The names of the capabilities on `caller`'s surface only because they keep the default
/// `surfaces()`, which is every surface the crate compiles, in registration order. Each tool
/// surface warns about these at boot, since turning its feature on puts them on it unchanged.
/// A capability whose input is not an object is named too: no tool list shows it, but a tool
/// call reaches any capability on the surface by name, and runs it when its input schema accepts
/// the arguments sent. MCP always sends an object, which a `()` input refuses.
pub(crate) fn default_tools<U>(registry: &Registry<U>, caller: Caller) -> Vec<&str> {
    registry
        .entries()
        .filter(|entry| {
            entry.surfaces() == Surfaces::all() && entry.effective_surfaces().allows(caller)
        })
        .map(CapabilityEntry::name)
        .collect()
}
