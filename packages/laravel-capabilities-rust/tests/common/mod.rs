//! Shared test support: the reference catalog from `contract/wire/v1/reference-catalog.md`,
//! an in-memory harness, and the wire matcher from `contract/wire/v1/README.md`.
#![allow(dead_code)]

pub mod fake_db;
pub mod log;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use laravel_capabilities::prelude::*;
use laravel_capabilities::{
    Api, CapabilityBus, InMemoryIdempotencyStore, InMemoryTokenResolver, Registry, RegistryBuilder,
    RegistryConfig,
};
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub struct User {
    pub id: i64,
}

impl Actor for User {
    fn actor_id(&self) -> String {
        self.id.to_string()
    }
}

pub fn user(id: i64) -> Arc<User> {
    Arc::new(User { id })
}

/// Counts `run` calls per capability and holds the names whose `authorize` denies.
#[derive(Default)]
pub struct Probe {
    runs: Mutex<HashMap<String, usize>>,
    deny: Mutex<HashSet<String>>,
}

impl Probe {
    pub fn runs(&self, name: &str) -> usize {
        self.runs.lock().unwrap().get(name).copied().unwrap_or(0)
    }

    pub fn total_runs(&self) -> usize {
        self.runs.lock().unwrap().values().sum()
    }

    pub fn bump(&self, name: &str) -> i64 {
        let mut runs = self.runs.lock().unwrap();
        let count = runs.entry(name.to_string()).or_insert(0);
        *count += 1;
        *count as i64
    }

    pub fn deny(&self, name: &str) {
        self.deny.lock().unwrap().insert(name.to_string());
    }

    pub fn denies(&self, name: &str) -> bool {
        self.deny.lock().unwrap().contains(name)
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageInput {
    #[schemars(length(max = 200))]
    pub message: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageOutput {
    pub message: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CountOutput {
    pub count: i64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Address {
    #[schemars(length(min = 1, max = 80))]
    pub city: String,
    pub postcode: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub sku: String,
    #[schemars(range(min = 1))]
    pub amount: i64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateInput {
    #[schemars(range(min = 1))]
    pub quantity: i64,
    #[schemars(length(min = 1, max = 40))]
    pub title: String,
    pub address: Address,
    pub lines: Vec<Line>,
    pub reference: Uuid,
    #[schemars(length(max = 200))]
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NameInput {
    #[schemars(length(min = 1, max = 40))]
    pub name: String,
}

/// Declares `count` an integer but carries a string, so it fails its own output schema.
#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BadCountOutput {
    #[schemars(with = "i64")]
    pub count: String,
}

pub struct RefEcho(pub Arc<Probe>);
pub struct RefCreate(pub Arc<Probe>);
pub struct RefHttpOnly(pub Arc<Probe>);
pub struct RefForbidden(pub Arc<Probe>);
pub struct RefDomainError(pub Arc<Probe>);
pub struct RefBadOutput(pub Arc<Probe>);

impl Capability<User> for RefEcho {
    const NAME: &'static str = "ref-echo";
    const DESCRIPTION: &'static str = "Read-only. Returns its input.";
    type Input = MessageInput;
    type Output = MessageOutput;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP | Surfaces::CLI
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        (!self.0.denies(Self::NAME)).into()
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        input: MessageInput,
    ) -> Result<MessageOutput, DomainError> {
        self.0.bump(Self::NAME);
        Ok(MessageOutput {
            message: input.message,
        })
    }
}

impl Capability<User> for RefCreate {
    const NAME: &'static str = "ref-create";
    const DESCRIPTION: &'static str = "Mutating. Returns a counter that increments per run.";
    type Input = CreateInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP | Surfaces::CLI
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &CreateInput) -> Decision {
        (!self.0.denies(Self::NAME)).into()
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: CreateInput,
    ) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

impl Capability<User> for RefHttpOnly {
    const NAME: &'static str = "ref-http-only";
    const DESCRIPTION: &'static str = "Mutating. Only on the http surface.";
    type Input = NameInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        (!self.0.denies(Self::NAME)).into()
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

impl Capability<User> for RefForbidden {
    const NAME: &'static str = "ref-forbidden";
    const DESCRIPTION: &'static str = "Mutating. authorize always denies.";
    type Input = MessageInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP | Surfaces::CLI
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        Decision::Deny
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: MessageInput,
    ) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

impl Capability<User> for RefDomainError {
    const NAME: &'static str = "ref-domain-error";
    const DESCRIPTION: &'static str = "Mutating. run fails with domain_error.";
    type Input = MessageInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP | Surfaces::CLI
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        (!self.0.denies(Self::NAME)).into()
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: MessageInput,
    ) -> Result<CountOutput, DomainError> {
        self.0.bump(Self::NAME);
        Err(DomainError::new("The reference capability always fails."))
    }
}

impl Capability<User> for RefBadOutput {
    const NAME: &'static str = "ref-bad-output";
    const DESCRIPTION: &'static str = "Mutating. run returns output that fails its schema.";
    type Input = MessageInput;
    type Output = BadCountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP | Surfaces::CLI
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        (!self.0.denies(Self::NAME)).into()
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: MessageInput,
    ) -> Result<BadCountOutput, DomainError> {
        self.0.bump(Self::NAME);
        Ok(BadCountOutput {
            count: "not-a-number".to_string(),
        })
    }
}

pub fn reference_builder(probe: &Arc<Probe>) -> RegistryBuilder<User> {
    RegistryBuilder::new()
        .add(RefEcho(probe.clone()))
        .add(RefCreate(probe.clone()))
        .add(RefHttpOnly(probe.clone()))
        .add(RefForbidden(probe.clone()))
        .add(RefDomainError(probe.clone()))
        .add(RefBadOutput(probe.clone()))
}

/// Only the `http` and `cli` surfaces are enabled in the replay registry.
pub fn reference_config() -> RegistryConfig {
    RegistryConfig {
        surfaces: vec!["http".to_string(), "cli".to_string()],
        ..RegistryConfig::default()
    }
}

/// A settable clock shared by the in-memory stores of one harness.
#[derive(Clone)]
pub struct TestClock(Arc<Mutex<SystemTime>>);

impl Default for TestClock {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
        )))
    }
}

impl TestClock {
    pub fn now(&self) -> SystemTime {
        *self.0.lock().unwrap()
    }

    pub fn advance(&self, by: Duration) {
        let mut now = self.0.lock().unwrap();
        *now += by;
    }

    pub fn source(&self) -> impl Fn() -> SystemTime + Send + Sync + 'static {
        let clock = self.0.clone();
        move || *clock.lock().unwrap()
    }
}

pub struct Harness {
    pub api: Api<User>,
    pub bus: CapabilityBus<User>,
    pub probe: Arc<Probe>,
    pub store: Arc<InMemoryIdempotencyStore>,
    pub tokens: Arc<InMemoryTokenResolver<User>>,
    pub clock: TestClock,
}

impl Harness {
    pub fn registry(&self) -> &Registry<User> {
        self.bus.registry()
    }

    pub fn token(&self, user_id: i64, caller: &str) -> String {
        self.tokens.issue(user(user_id), caller, None)
    }
}

pub fn harness() -> Harness {
    let probe = Arc::new(Probe::default());
    harness_with(reference_builder(&probe), &reference_config(), probe)
}

pub fn harness_with(
    builder: RegistryBuilder<User>,
    config: &RegistryConfig,
    probe: Arc<Probe>,
) -> Harness {
    let clock = TestClock::default();
    let registry = builder.build(config).expect("the registry boots");
    let store = Arc::new(InMemoryIdempotencyStore::with_clock(clock.source()));
    let tokens = Arc::new(InMemoryTokenResolver::with_clock(clock.source()));
    let bus = CapabilityBus::new(registry, store.clone());
    let api = Api::new(bus.clone(), tokens.clone());
    Harness {
        api,
        bus,
        probe,
        store,
        tokens,
        clock,
    }
}

/// A valid `ref-create` input.
pub fn create_body() -> Value {
    serde_json::json!({
        "quantity": 2,
        "title": "Widget",
        "address": { "city": "Sydney", "postcode": "2000" },
        "lines": [{ "sku": "A-1", "amount": 5 }],
        "reference": "3f2c9a4e-8b1d-4c6e-9f0a-1b2c3d4e5f60",
        "note": null
    })
}

pub fn fixture_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/wire/v1")
        .join(relative)
}

pub fn read_fixture(relative: &str) -> Value {
    let path = fixture_path(relative);
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

/// Match `actual` against `expected` by the wire matcher rules. Returns every mismatch.
pub fn match_body(expected: &Value, actual: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    match_value(expected, actual, "body", None, &mut errors);
    errors
}

fn match_value(
    expected: &Value,
    actual: &Value,
    at: &str,
    key: Option<&str>,
    errors: &mut Vec<String>,
) {
    match expected {
        Value::String(s) if s == "{{string}}" => {
            if !matches!(actual, Value::String(a) if !a.is_empty()) {
                errors.push(format!("{at}: expected a non-empty string, got {actual}"));
            }
        }
        Value::String(s) if s == "{{schema}}" => {
            if !actual.is_object() {
                errors.push(format!("{at}: expected a schema object, got {actual}"));
            }
        }
        Value::Object(fields) => {
            let Some(actual_fields) = actual.as_object() else {
                errors.push(format!("{at}: expected an object, got {actual}"));
                return;
            };
            for (name, want) in fields {
                let path = format!("{at}.{name}");
                match actual_fields.get(name) {
                    Some(got) => match_value(want, got, &path, Some(name), errors),
                    None => errors.push(format!("{path}: missing")),
                }
            }
        }
        Value::Array(items) => {
            let Some(actual_items) = actual.as_array() else {
                errors.push(format!("{at}: expected an array, got {actual}"));
                return;
            };
            match key {
                Some("capabilities") => match_keyed(items, actual_items, "name", at, errors),
                Some("violations") => match_keyed(items, actual_items, "field", at, errors),
                _ => {
                    if items.len() != actual_items.len() {
                        errors.push(format!(
                            "{at}: expected {} items, got {}",
                            items.len(),
                            actual_items.len()
                        ));
                        return;
                    }
                    for (i, (want, got)) in items.iter().zip(actual_items).enumerate() {
                        match_value(want, got, &format!("{at}.{i}"), None, errors);
                    }
                }
            }
        }
        _ => {
            if expected != actual {
                errors.push(format!("{at}: expected {expected}, got {actual}"));
            }
        }
    }
}

fn match_keyed(items: &[Value], actual: &[Value], by: &str, at: &str, errors: &mut Vec<String>) {
    let want: HashSet<&str> = items.iter().filter_map(|i| i[by].as_str()).collect();
    let got: HashSet<&str> = actual.iter().filter_map(|i| i[by].as_str()).collect();
    if want != got {
        let mut want: Vec<_> = want.into_iter().collect();
        let mut got: Vec<_> = got.into_iter().collect();
        want.sort_unstable();
        got.sort_unstable();
        errors.push(format!("{at}: expected {by} set {want:?}, got {got:?}"));
        return;
    }
    for item in items {
        let id = item[by].as_str().unwrap_or_default();
        if let Some(row) = actual.iter().find(|row| row[by].as_str() == Some(id)) {
            match_value(item, row, &format!("{at}[{id}]"), None, errors);
        }
    }
}
