//! Schema: the emitted reference catalog equals `schemas/rust.json`, every vector in
//! `schema-vectors.json` gets its marked verdict, and violation paths use the PHP format.

mod common;

use std::sync::Arc;

use common::{Probe, reference_builder, reference_config};
use laravel_capabilities::prelude::*;
use laravel_capabilities::{Registry, RegistryBuilder, RegistryConfig};
use serde_json::{Value, json};

fn registry() -> Registry<common::User> {
    reference_builder(&Arc::new(Probe::default()))
        .build(&reference_config())
        .expect("the reference registry boots")
}

#[test]
fn emitted_catalog_equals_the_rust_snapshot() {
    let emitted = Value::Object(registry().schema_snapshot());
    if let Ok(path) = std::env::var("WRITE_RUST_SCHEMAS") {
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&emitted).unwrap() + "\n",
        )
        .unwrap();
    }
    let snapshot = common::read_fixture("schemas/rust.json");
    assert_eq!(
        emitted,
        snapshot,
        "the emitted catalog differs from schemas/rust.json:\n{}",
        serde_json::to_string_pretty(&emitted).unwrap()
    );
}

#[test]
fn schemas_are_inlined_draft_2020_12() {
    for (name, schemas) in registry().schema_snapshot() {
        for which in ["input_schema", "output_schema"] {
            let schema = &schemas[which];
            assert_eq!(
                schema["$schema"], "https://json-schema.org/draft/2020-12/schema",
                "{name} {which}"
            );
            let text = schema.to_string();
            assert!(!text.contains("$ref"), "{name} {which} has a $ref: {text}");
            assert!(!text.contains("$defs"), "{name} {which} has $defs: {text}");
        }
    }
}

#[test]
fn every_schema_vector_gets_its_verdict() {
    let registry = registry();
    let vectors = common::read_fixture("schema-vectors.json");
    let mut checked = 0;
    for (capability, sets) in vectors.as_object().unwrap() {
        for vector in sets["accept"].as_array().unwrap() {
            checked += 1;
            let result = registry.validate_input(capability, &vector["input"]);
            assert_eq!(result, Ok(()), "{capability} accept {}", vector["name"]);
        }
        for vector in sets["reject"].as_array().unwrap() {
            checked += 1;
            let result = registry.validate_input(capability, &vector["input"]);
            assert!(
                matches!(&result, Err(v) if !v.is_empty()),
                "{capability} reject {}: {result:?}",
                vector["name"]
            );
        }
    }
    assert!(checked >= 25, "only {checked} vectors checked");
}

#[test]
fn validating_an_unknown_capability_is_an_error() {
    let result = registry().validate_input("nope", &json!({}));
    assert_eq!(result.unwrap_err()[0].field, "(root)");
}

fn fields(input: Value) -> Vec<String> {
    let mut fields: Vec<String> = registry()
        .validate_input("ref-create", &input)
        .unwrap_err()
        .into_iter()
        .map(|v| {
            assert!(!v.message.is_empty(), "{} has no message", v.field);
            v.field
        })
        .collect();
    fields.sort();
    fields
}

#[test]
fn violation_paths_use_the_php_format() {
    let mut body = common::create_body();
    body["lines"] = json!([{ "sku": "A-1", "amount": 5 }, { "sku": "B-2", "amount": "five" }]);
    assert_eq!(fields(body), ["lines.1.amount"]);
}

#[test]
fn a_missing_property_is_reported_at_its_own_path() {
    let mut body = common::create_body();
    body["address"] = json!({ "city": "Sydney" });
    body.as_object_mut().unwrap().remove("quantity");
    assert_eq!(fields(body), ["address.postcode", "quantity"]);
}

#[test]
fn an_extra_property_is_reported_at_its_own_path() {
    let mut body = common::create_body();
    body["address"]["country"] = json!("AU");
    body["colour"] = json!("red");
    body["lines"][0]["size"] = json!(1);
    assert_eq!(fields(body), ["address.country", "colour", "lines.0.size"]);
}

#[test]
fn a_root_level_type_error_is_reported_at_root() {
    assert_eq!(fields(json!([1, 2])), ["(root)"]);
}

#[test]
fn format_is_asserted() {
    let mut body = common::create_body();
    body["reference"] = json!("not-a-uuid");
    assert_eq!(fields(body), ["reference"]);
}

/// An input type whose schema does not compile fails boot.
struct Broken;

impl JsonSchema for Broken {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Broken".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": 12 })
    }
}

impl Serialize for Broken {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_unit()
    }
}

impl<'de> Deserialize<'de> for Broken {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        <()>::deserialize(d).map(|()| Broken)
    }
}

struct BrokenInput;

impl Capability<common::User> for BrokenInput {
    const NAME: &'static str = "broken-input";
    const DESCRIPTION: &'static str = "Its input schema does not compile.";
    type Input = Broken;
    type Output = common::CountOutput;

    async fn authorize(&self, _: &Invocation<common::User>, _: &Broken) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _: &Invocation<common::User>,
        _: Broken,
    ) -> Result<common::CountOutput, DomainError> {
        Ok(common::CountOutput { count: 0 })
    }
}

struct BrokenOutput;

impl Capability<common::User> for BrokenOutput {
    const NAME: &'static str = "broken-output";
    const DESCRIPTION: &'static str = "Its output schema does not compile.";
    type Input = common::MessageInput;
    type Output = Broken;

    async fn authorize(&self, _: &Invocation<common::User>, _: &common::MessageInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _: &Invocation<common::User>,
        _: common::MessageInput,
    ) -> Result<Broken, DomainError> {
        Ok(Broken)
    }
}

#[test]
fn a_schema_that_does_not_compile_fails_boot() {
    for builder in [
        RegistryBuilder::<common::User>::new().add(BrokenInput),
        RegistryBuilder::<common::User>::new().add(BrokenOutput),
    ] {
        let error = builder
            .build(&RegistryConfig::default())
            .expect_err("boot fails");
        assert!(
            matches!(error, laravel_capabilities::BootError::InvalidSchema { .. }),
            "{error}"
        );
        assert!(error.to_string().contains("broken-"), "{error}");
    }
}
