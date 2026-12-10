//! JSON Schema emission from typed input and output, validation with PHP-format violation
//! paths, and the canonical request hash.

use std::fmt::Write as _;

use jsonschema::error::ValidationErrorKind;
use jsonschema::paths::LocationSegment;
use jsonschema::{Draft, Validator};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::Violation;

/// The field name of a violation that is about the whole input.
pub(crate) const ROOT: &str = "(root)";

/// The draft 2020-12 schema of `T`, with every subschema inlined.
pub(crate) fn schema_for<T: JsonSchema>() -> Value {
    let generator = SchemaSettings::draft2020_12()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator();
    generator.into_root_schema_for::<T>().into()
}

/// Compile a schema, asserting formats.
pub(crate) fn compile(schema: &Value) -> Result<Validator, String> {
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .build(schema)
        .map_err(|e| e.to_string())
}

/// Every violation of `instance` against `validator`, with dotted paths such as
/// `lines.1.amount`. A missing property is reported at its own path, and each unexpected
/// property at its own path.
pub(crate) fn violations(validator: &Validator, instance: &Value) -> Vec<Violation> {
    let mut found = Vec::new();
    for error in validator.iter_errors(instance) {
        let parent: Vec<String> = error
            .instance_path()
            .iter()
            .map(|segment| match segment {
                LocationSegment::Property(name) => name.to_string(),
                LocationSegment::Index(index) => index.to_string(),
            })
            .collect();
        match error.kind() {
            ValidationErrorKind::Required { property } => {
                let name = property
                    .as_str()
                    .map_or_else(|| property.to_string(), str::to_string);
                found.push(Violation::new(
                    join(&parent, Some(&name)),
                    format!("The {name} field is required."),
                ));
            }
            ValidationErrorKind::AdditionalProperties { unexpected } => {
                for name in unexpected {
                    found.push(Violation::new(
                        join(&parent, Some(name)),
                        format!("\"{name}\" is not allowed."),
                    ));
                }
            }
            _ => found.push(Violation::new(
                join(&parent, None),
                error.masked().to_string(),
            )),
        }
    }
    found
}

fn join(parent: &[String], child: Option<&str>) -> String {
    let mut parts: Vec<&str> = parent.iter().map(String::as_str).collect();
    parts.extend(child);
    if parts.is_empty() {
        ROOT.to_string()
    } else {
        parts.join(".")
    }
}

/// SHA-256 hex of the canonical JSON of `input`: object keys sorted, no whitespace.
pub(crate) fn request_hash<T: Serialize>(input: &T) -> Result<String, serde_json::Error> {
    let value = serde_json::to_value(input)?;
    let mut canonical = String::new();
    write_canonical(&value, &mut canonical);
    Ok(hex(&Sha256::digest(canonical.as_bytes())))
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(&fields[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// Lowercase hex of `bytes`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_hash_sorts_keys_at_every_depth() {
        let a = request_hash(&json!({ "b": [{ "y": 1, "x": "é" }], "a": null })).unwrap();
        let b = request_hash(&json!({ "a": null, "b": [{ "x": "é", "y": 1 }] })).unwrap();
        assert_eq!(a, b);
        let mut canonical = String::new();
        write_canonical(
            &json!({ "b": [{ "y": 1, "x": "q\"" }], "a": null }),
            &mut canonical,
        );
        assert_eq!(canonical, r#"{"a":null,"b":[{"x":"q\"","y":1}]}"#);
    }
}
