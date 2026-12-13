//! RS-021, the `agent` surface (feature `agent`): `CapabilityBus::tools` exports the catalog as
//! LLM tool definitions and `CapabilityBus::call_tool` runs a tool call through the pipeline as
//! `Caller::Agent`. No app, no LLM client: the bus is called directly, as an app's assistant
//! would call it.
#![cfg(feature = "agent")]

mod common;

use std::sync::Arc;

use laravel_capabilities::prelude::*;
use laravel_capabilities::{
    BootError, CapabilitiesConfig, CapabilitiesServiceProvider, CapabilityBus, ErrorCode,
    InMemoryIdempotencyStore, RegistryBuilder, RegistryConfig, ToolDefinition,
};
use serde_json::{Value, json};

use common::log::Log;
use common::{CountOutput, MessageInput, MessageOutput, NameInput, Probe, RefEcho, User, user};

/// Read-only, on `agent` and `http`. Its `authorize` lets only `Caller::Agent` through, so a
/// success proves the call came in as the agent.
struct AgentEcho(Arc<Probe>);

impl Capability<User> for AgentEcho {
    const NAME: &'static str = "agent-echo";
    const DESCRIPTION: &'static str = "Read-only. Returns its input.";
    type Input = MessageInput;
    type Output = MessageOutput;

    fn surfaces() -> Surfaces {
        Surfaces::AGENT | Surfaces::HTTP
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        self.0.bump("authorize");
        (!self.0.denies(Self::NAME) && cx.caller() == Caller::Agent).into()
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

/// Mutating, on `agent` alone: a counter that increments per run.
struct AgentCount(Arc<Probe>);

impl Capability<User> for AgentCount {
    const NAME: &'static str = "agent-count";
    const DESCRIPTION: &'static str = "Mutating. Counts its runs.";
    type Input = NameInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::AGENT
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        self.0.bump("authorize");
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

/// Mutating, on `agent`, with no input: its schema is not an object, so it is no tool.
struct AgentNoInput(Arc<Probe>);

impl Capability<User> for AgentNoInput {
    const NAME: &'static str = "agent-no-input";
    const DESCRIPTION: &'static str = "Mutating. Takes no input.";
    type Input = ();
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::AGENT
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &()) -> Decision {
        Decision::Allow
    }

    async fn run(&self, _cx: &Invocation<User>, _input: ()) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

/// Mutating, keeping the default `surfaces()`: every compiled surface, `agent` included.
struct DefaultWrite(Arc<Probe>);

impl Capability<User> for DefaultWrite {
    const NAME: &'static str = "default-write";
    const DESCRIPTION: &'static str = "Mutating. Keeps the default surfaces.";
    type Input = NameInput;
    type Output = CountOutput;

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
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

/// Mutating, keeping the default `surfaces()`, with no input: no tool to list, yet on `agent`.
struct DefaultNoInput(Arc<Probe>);

impl Capability<User> for DefaultNoInput {
    const NAME: &'static str = "default-no-input";
    const DESCRIPTION: &'static str = "Mutating. Takes no input. Keeps the default surfaces.";
    type Input = ();
    type Output = CountOutput;

    async fn authorize(&self, _cx: &Invocation<User>, _input: &()) -> Decision {
        Decision::Allow
    }

    async fn run(&self, _cx: &Invocation<User>, _input: ()) -> Result<CountOutput, DomainError> {
        Ok(CountOutput {
            count: self.0.bump(Self::NAME),
        })
    }
}

/// A bus over `agent-echo`, `agent-count`, `agent-no-input`, `default-write` and `ref-echo`
/// (`http` and `cli` only), with `surfaces` as the global set (`None`: the default, every
/// compiled surface).
fn bus(surfaces: Option<&[&str]>) -> (CapabilityBus<User>, Arc<Probe>) {
    let probe = Arc::new(Probe::default());
    let mut config = RegistryConfig::default();
    if let Some(surfaces) = surfaces {
        config.surfaces = surfaces.iter().map(|name| name.to_string()).collect();
    }
    let registry = RegistryBuilder::<User>::new()
        .add(AgentEcho(probe.clone()))
        .add(AgentCount(probe.clone()))
        .add(AgentNoInput(probe.clone()))
        .add(DefaultWrite(probe.clone()))
        .add(RefEcho(probe.clone()))
        .build(&config)
        .expect("the registry boots");
    let bus = CapabilityBus::new(registry, Arc::new(InMemoryIdempotencyStore::new()));
    (bus, probe)
}

fn names(tools: &[ToolDefinition]) -> Vec<&str> {
    tools.iter().map(|tool| tool.name.as_str()).collect()
}

fn tool<'a>(tools: &'a [ToolDefinition], name: &str) -> &'a ToolDefinition {
    tools
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| panic!("{name} is a tool"))
}

// ---------------------------------------------------------------------------------------------
// The surface and the caller.
// ---------------------------------------------------------------------------------------------

#[test]
fn agent_is_a_compiled_surface_named_last() {
    assert!(Surfaces::all().contains(Surfaces::AGENT));
    assert_eq!(Surfaces::all().names().last(), Some(&"agent"));
    assert_eq!(Surfaces::from_names(["agent"]).unwrap(), Surfaces::AGENT);
    assert_eq!(Surfaces::AGENT.names(), ["agent"]);
    assert_eq!(
        RegistryConfig::default()
            .surfaces
            .last()
            .map(String::as_str),
        Some("agent"),
        "the default global set is every compiled surface"
    );
    assert!(
        Surfaces::from_names(["ftp"])
            .unwrap_err()
            .to_string()
            .ends_with(" and agent"),
        "the unknown-surface message names agent last"
    );
    assert_eq!(
        Surfaces::from_names(["AGENT"]).unwrap_err(),
        BootError::UnknownSurface("AGENT".to_string())
    );
}

#[test]
fn the_agent_caller_needs_the_agent_surface() {
    assert_eq!(Caller::Agent.as_str(), "agent");
    assert_eq!(Caller::Agent.to_string(), "agent");
    assert_eq!(Caller::Agent.surface(), Surfaces::AGENT);
    assert_eq!(serde_json::to_value(Caller::Agent).unwrap(), "agent");
    assert!(Surfaces::AGENT.allows(Caller::Agent));
    assert!(!Surfaces::AGENT.allows(Caller::Http));
    assert!(
        !(Surfaces::WEB | Surfaces::HTTP | Surfaces::CLI | Surfaces::JOB).allows(Caller::Agent)
    );
}

#[test]
fn no_token_resolves_to_the_agent_caller() {
    assert_eq!(Caller::from_token_value("agent"), None);
}

// ---------------------------------------------------------------------------------------------
// `tools`: the catalog as tool definitions.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn tools_lists_only_agent_surface_capabilities_in_registration_order() {
    let (bus, _) = bus(None);
    let tools = bus.tools(user(1));
    assert_eq!(
        names(&tools),
        ["agent-echo", "agent-count", "default-write"],
        "ref-echo is not on agent, and agent-no-input takes no object"
    );
}

#[tokio::test]
async fn tools_is_empty_when_config_leaves_agent_off() {
    let (bus, _) = bus(Some(&["web", "http", "cli", "artisan", "job"]));
    assert!(bus.tools(user(1)).is_empty());
}

#[tokio::test]
async fn listing_tools_does_not_authorize() {
    let (bus, probe) = bus(None);
    probe.deny("agent-echo");
    probe.deny("agent-count");
    let tools = bus.tools(user(1));
    assert_eq!(probe.runs("authorize"), 0);
    assert_eq!(probe.total_runs(), 0);
    assert_eq!(
        names(&tools),
        ["agent-echo", "agent-count", "default-write"],
        "a capability whose authorize would deny is still listed; the call is what authorizes"
    );
}

#[tokio::test]
async fn a_mutating_tool_offers_an_optional_idempotency_key() {
    let (bus, _) = bus(None);
    let tools = bus.tools(user(1));

    let echo = tool(&tools, "agent-echo");
    assert_eq!(echo.description, "Read-only. Returns its input.");
    assert!(
        echo.input_schema["properties"]
            .get("idempotency_key")
            .is_none()
    );

    for name in ["agent-count", "default-write"] {
        let schema = &tool(&tools, name).input_schema;
        assert_eq!(schema["type"], "object");
        assert_eq!(
            schema["properties"]["idempotency_key"],
            json!({ "type": "string", "pattern": "^[A-Za-z0-9._:-]{1,128}$" }),
            "{name}"
        );
        let required = schema["required"].as_array().unwrap();
        assert!(required.contains(&json!("name")), "{name}");
        assert!(!required.contains(&json!("idempotency_key")), "{name}");
    }
}

#[tokio::test]
async fn a_tool_definition_is_an_anthropic_messages_api_tool() {
    let (bus, _) = bus(None);
    let tools = bus.tools(user(1));
    let echo = serde_json::to_value(tool(&tools, "agent-echo")).unwrap();
    assert_eq!(
        echo,
        json!({
            "name": "agent-echo",
            "description": "Read-only. Returns its input.",
            "input_schema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "title": "MessageInput",
                "type": "object",
                "properties": {
                    "message": { "type": "string", "maxLength": 200 }
                },
                "required": ["message"],
                "additionalProperties": false
            }
        })
    );
    // The whole list is the `tools` array of a Messages API request.
    let list = serde_json::to_value(&tools).unwrap();
    assert_eq!(list[0], echo);
    assert_eq!(list.as_array().unwrap().len(), 3);
}

// ---------------------------------------------------------------------------------------------
// `call_tool`: the pipeline as `Caller::Agent`.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn call_tool_runs_the_pipeline_as_the_agent() {
    let (bus, probe) = bus(None);
    // Installs the recorder before the call, so the call's audit line is kept.
    let before = Log::audits().len();
    let invoked = bus
        .call_tool(user(1), "agent-echo", json!({ "message": "hello" }))
        .await
        .expect("the call succeeds");
    assert_eq!(invoked.data, json!({ "message": "hello" }));
    assert!(!invoked.idempotent_replay);
    assert_eq!(probe.runs("agent-echo"), 1);

    let audits = Log::audits();
    assert_eq!(audits.len(), before + 1);
    let audit = audits.last().expect("an audit line");
    assert_eq!(audit.str_field("caller"), Some("agent"));
    assert_eq!(audit.str_field("capability"), Some("agent-echo"));
    assert_eq!(audit.str_field("result"), Some("success"));
}

#[tokio::test]
async fn call_tool_validates_the_arguments_before_authorize_and_run() {
    let (bus, probe) = bus(None);
    let failure = bus
        .call_tool(user(1), "agent-count", json!({ "name": "" }))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert!(!failure.violations.is_empty());
    let failure = bus
        .call_tool(user(1), "agent-count", json!({ "name": "a", "extra": 1 }))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    let failure = bus
        .call_tool(user(1), "agent-count", Value::Null)
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(probe.runs("authorize"), 0);
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn call_tool_is_forbidden_when_authorize_denies() {
    let (bus, probe) = bus(None);
    probe.deny("agent-count");
    let before = Log::audits().len();
    let failure = bus
        .call_tool(user(1), "agent-count", json!({ "name": "a" }))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(probe.runs("authorize"), 1);
    assert_eq!(probe.runs("agent-count"), 0);
    let audits = Log::audits();
    assert_eq!(audits.len(), before + 1, "a deny is audited");
    assert_eq!(audits.last().unwrap().str_field("caller"), Some("agent"));
}

#[tokio::test]
async fn call_tool_on_a_capability_off_the_agent_surface_is_forbidden() {
    let (bus, probe) = bus(None);
    let before = Log::audits().len();
    let failure = bus
        .call_tool(user(1), "ref-echo", json!({ "message": "hi" }))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(
        failure.message,
        "Capability \"ref-echo\" is not available on the agent surface."
    );
    assert_eq!(probe.total_runs(), 0);
    let audits = Log::audits();
    assert_eq!(audits.len(), before + 1, "a surface deny is audited");
    assert_eq!(audits.last().unwrap().str_field("caller"), Some("agent"));
}

#[tokio::test]
async fn call_tool_is_forbidden_when_config_leaves_agent_off() {
    let (bus, probe) = bus(Some(&["http", "cli"]));
    let failure = bus
        .call_tool(user(1), "agent-echo", json!({ "message": "hi" }))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn call_tool_on_an_unknown_tool_is_not_found() {
    let (bus, probe) = bus(None);
    let failure = bus.call_tool(user(1), "nope", json!({})).await.unwrap_err();
    assert_eq!(failure.code, ErrorCode::NotFound);
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn call_tool_with_the_same_key_twice_runs_once_and_replays() {
    let (bus, probe) = bus(None);
    let arguments = json!({ "name": "a", "idempotency_key": "retry-1" });
    let first = bus
        .call_tool(user(1), "agent-count", arguments.clone())
        .await
        .unwrap();
    let second = bus
        .call_tool(user(1), "agent-count", arguments)
        .await
        .unwrap();
    assert_eq!(first.data, json!({ "count": 1 }));
    assert!(!first.idempotent_replay);
    assert_eq!(second.data, json!({ "count": 1 }));
    assert!(second.idempotent_replay);
    assert_eq!(probe.runs("agent-count"), 1);

    let reused = bus
        .call_tool(
            user(1),
            "agent-count",
            json!({ "name": "b", "idempotency_key": "retry-1" }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        reused.code,
        ErrorCode::Conflict,
        "the key with other arguments"
    );

    let fresh = bus
        .call_tool(
            user(1),
            "agent-count",
            json!({ "name": "a", "idempotency_key": "retry-2" }),
        )
        .await
        .unwrap();
    assert_eq!(fresh.data, json!({ "count": 2 }));
    assert_eq!(probe.runs("agent-count"), 2);
}

#[tokio::test]
async fn call_tool_still_runs_a_capability_that_is_no_tool() {
    // `agent-no-input` is on `agent` but takes no object, so `tools` leaves it out; a call by
    // name still goes through the pipeline.
    let (bus, probe) = bus(None);
    let invoked = bus
        .call_tool(user(1), "agent-no-input", Value::Null)
        .await
        .unwrap();
    assert_eq!(invoked.data, json!({ "count": 1 }));
    assert_eq!(probe.runs("agent-no-input"), 1);
}

// ---------------------------------------------------------------------------------------------
// `call_tool_with_key`: the app's own key for a tool call.
// ---------------------------------------------------------------------------------------------

/// A Messages API `tool_use` id, which an app already holds for each tool call.
const TOOL_USE_ID: &str = "toolu_01A09q90qw90lq917835lq9";

#[tokio::test]
async fn call_tool_with_key_runs_a_replayed_tool_use_once_when_the_model_sent_no_key() {
    // The app's worker crashes after `run` and before it saves the tool result, then replays
    // the same tool_use. The model left out `idempotency_key`; the tool_use id still holds it.
    let (bus, probe) = bus(None);
    let first = bus
        .call_tool_with_key(
            user(1),
            "agent-count",
            json!({ "name": "a" }),
            Some(TOOL_USE_ID),
        )
        .await
        .unwrap();
    let again = bus
        .call_tool_with_key(
            user(1),
            "agent-count",
            json!({ "name": "a" }),
            Some(TOOL_USE_ID),
        )
        .await
        .unwrap();
    assert_eq!(first.data, json!({ "count": 1 }));
    assert!(!first.idempotent_replay);
    assert_eq!(again.data, json!({ "count": 1 }));
    assert!(again.idempotent_replay);
    assert_eq!(probe.runs("agent-count"), 1);

    let audits = Log::audits();
    assert_eq!(audits.last().unwrap().str_field("caller"), Some("agent"));
}

#[tokio::test]
async fn the_apps_key_wins_over_the_models_key() {
    let (bus, probe) = bus(None);
    bus.call_tool_with_key(
        user(1),
        "agent-count",
        json!({ "name": "a", "idempotency_key": "model-1" }),
        Some(TOOL_USE_ID),
    )
    .await
    .unwrap();
    // The same tool_use with another model key replays: the model's key is dropped, not hashed.
    let replay = bus
        .call_tool_with_key(
            user(1),
            "agent-count",
            json!({ "name": "a", "idempotency_key": "model-2" }),
            Some(TOOL_USE_ID),
        )
        .await
        .unwrap();
    assert!(replay.idempotent_replay);
    // The model's key was never claimed, so a call under it runs.
    let fresh = bus
        .call_tool(
            user(1),
            "agent-count",
            json!({ "name": "a", "idempotency_key": "model-1" }),
        )
        .await
        .unwrap();
    assert!(!fresh.idempotent_replay);
    assert_eq!(probe.runs("agent-count"), 2);
}

#[tokio::test]
async fn without_the_apps_key_the_models_key_is_the_fallback() {
    let (bus, probe) = bus(None);
    let arguments = json!({ "name": "a", "idempotency_key": "model-1" });
    for _ in 0..2 {
        bus.call_tool_with_key(user(1), "agent-count", arguments.clone(), None)
            .await
            .unwrap();
    }
    assert_eq!(probe.runs("agent-count"), 1);

    // With no key at all, each call runs.
    for _ in 0..2 {
        bus.call_tool_with_key(user(1), "agent-count", json!({ "name": "a" }), None)
            .await
            .unwrap();
    }
    assert_eq!(probe.runs("agent-count"), 3);
}

#[tokio::test]
async fn a_bad_app_key_fails_validation_before_authorize() {
    let (bus, probe) = bus(None);
    let failure = bus
        .call_tool_with_key(
            user(1),
            "agent-count",
            json!({ "name": "a" }),
            Some("not a key"),
        )
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ValidationFailed);
    assert_eq!(failure.violations[0].field, "idempotency_key");
    assert_eq!(probe.runs("authorize"), 0);
    assert_eq!(probe.total_runs(), 0);
}

// ---------------------------------------------------------------------------------------------
// MCP and agent stay apart when both are compiled.
// ---------------------------------------------------------------------------------------------

/// Read-only, on `mcp` alone.
#[cfg(feature = "mcp")]
struct McpOnly(Arc<Probe>);

#[cfg(feature = "mcp")]
impl Capability<User> for McpOnly {
    const NAME: &'static str = "mcp-only";
    const DESCRIPTION: &'static str = "Read-only. On MCP alone.";
    type Input = MessageInput;
    type Output = MessageOutput;

    fn surfaces() -> Surfaces {
        Surfaces::MCP
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        Decision::Allow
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

#[cfg(feature = "mcp")]
#[tokio::test]
async fn an_mcp_only_capability_is_no_agent_tool_and_call_tool_refuses_it() {
    let probe = Arc::new(Probe::default());
    let registry = RegistryBuilder::<User>::new()
        .add(McpOnly(probe.clone()))
        .add(AgentEcho(probe.clone()))
        .build(&RegistryConfig::default())
        .expect("the registry boots");
    let bus = CapabilityBus::new(registry, Arc::new(InMemoryIdempotencyStore::new()));
    assert_eq!(names(&bus.tools(user(1))), ["agent-echo"]);
    let failure = bus
        .call_tool(user(1), "mcp-only", json!({ "message": "hi" }))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::Forbidden);
    assert_eq!(
        failure.message,
        "Capability \"mcp-only\" is not available on the agent surface."
    );
    assert_eq!(probe.total_runs(), 0);
}

// ---------------------------------------------------------------------------------------------
// The boot warning for tools on `agent` by default.
// ---------------------------------------------------------------------------------------------

/// The `capabilities` field of each `agent` warning that mounting a provider with
/// `default-write`, `agent-echo` and `agent-no-input` writes, for `surfaces` in config
/// (`None`: the default).
fn agent_default_tool_warnings(surfaces: Option<&[&str]>) -> Vec<String> {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(DefaultWrite(probe.clone()))
        .add(AgentEcho(probe.clone()))
        .add(AgentNoInput(probe.clone()))
        .add(DefaultNoInput(probe));
    let mut config = CapabilitiesConfig::default();
    if let Some(surfaces) = surfaces {
        config.surfaces = surfaces.iter().map(|name| name.to_string()).collect();
    }
    let before = Log::warnings().len();
    provider.mount(&config).expect("mounts");
    Log::warnings()[before..]
        .iter()
        .filter(|line| line.str_field("surface") == Some("agent"))
        .filter_map(|line| line.str_field("capabilities").map(str::to_owned))
        .collect()
}

#[test]
fn boot_warns_about_each_tool_on_agent_only_by_default() {
    // `agent-echo` and `agent-no-input` name `agent` themselves, so neither is named.
    // `default-no-input` is not listed by `tools`, but `call_tool` runs it, so it is named.
    assert_eq!(
        agent_default_tool_warnings(None),
        ["default-write, default-no-input"]
    );
}

#[tokio::test]
async fn a_default_capability_with_no_input_is_no_listed_tool_yet_call_tool_runs_it() {
    // The boot warning names it for this reason: the model can still call it by name.
    let probe = Arc::new(Probe::default());
    let bus = CapabilityBus::new(
        RegistryBuilder::<User>::new()
            .add(DefaultNoInput(probe.clone()))
            .build(&RegistryConfig::default())
            .expect("builds"),
        Arc::new(InMemoryIdempotencyStore::new()),
    );
    assert!(bus.tools(user(1)).is_empty());
    let invoked = bus
        .call_tool(user(1), "default-no-input", Value::Null)
        .await
        .expect("runs");
    assert_eq!(invoked.data, json!({ "count": 1 }));
    assert_eq!(probe.runs("default-no-input"), 1);
}

#[test]
fn boot_does_not_warn_when_config_leaves_agent_off() {
    assert!(agent_default_tool_warnings(Some(&["http", "cli"])).is_empty());
}

#[test]
fn the_agent_feature_pulls_in_no_llm_client() {
    // The feature only compiles the surface: an app brings its own model client.
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("reads Cargo.toml");
    assert!(
        manifest.lines().any(|line| line.trim() == "agent = []"),
        "the agent feature enables no dependency"
    );
    let dependencies = manifest
        .split("\n[dependencies]\n")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("a [dependencies] table");
    for client in ["anthropic", "openai", "llm", "genai", "ollama"] {
        assert!(
            !dependencies.to_lowercase().contains(client),
            "{client} is no dependency"
        );
    }
}
