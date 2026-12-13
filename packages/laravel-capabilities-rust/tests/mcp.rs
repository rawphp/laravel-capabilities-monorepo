//! The `mcp` surface (feature `mcp`): a stateless JSON-RPC server at `POST {prefix}/mcp`, served
//! by a real Laravel for Rust app, and the `mcp` token caller in both resolvers.
#![cfg(feature = "mcp")]

mod common;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use laravel::Application;
use laravel::config::Env;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests, TestResponse};
use laravel_capabilities::prelude::*;
use laravel_capabilities::sql::{Db, Dialect, SqlValue, UserLoader};
use laravel_capabilities::{
    BootError, BoxFuture, CapabilitiesConfig, CapabilitiesServiceProvider, InMemoryTokenResolver,
    RegistryBuilder, RegistryConfig, ResolvedToken, StoreError, TokenResolver, hash_token,
};
use serde_json::{Value, json};

use common::fake_db::{FakeDb, FakeUsers, Reply, int};
use common::log::Log;
use common::{CountOutput, MessageInput, MessageOutput, NameInput, Probe, RefEcho, User, user};

const MCP: &str = "/api/capabilities/mcp";

/// Read-only, on `mcp` and `http`.
struct McpEcho(Arc<Probe>);

impl Capability<User> for McpEcho {
    const NAME: &'static str = "mcp-echo";
    const DESCRIPTION: &'static str = "Read-only. Returns its input.";
    type Input = MessageInput;
    type Output = MessageOutput;

    fn surfaces() -> Surfaces {
        Surfaces::MCP | Surfaces::HTTP
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, cx: &Invocation<User>, _input: &MessageInput) -> Decision {
        (!self.0.denies(Self::NAME) && matches!(cx.caller(), Caller::Mcp | Caller::Http)).into()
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

/// Mutating, on `mcp` alone: a counter that increments per run.
struct McpCount(Arc<Probe>);

impl Capability<User> for McpCount {
    const NAME: &'static str = "mcp-count";
    const DESCRIPTION: &'static str = "Mutating. Counts its runs.";
    type Input = NameInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::MCP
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

struct Mcp;

impl Capability<User> for Mcp {
    const NAME: &'static str = "mcp";
    const DESCRIPTION: &'static str = "Collides with the MCP route.";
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
        Ok(CountOutput { count: 0 })
    }
}

/// On `mcp`, with an input that is not an object: no MCP tool can take it.
struct McpNoInput;

impl Capability<User> for McpNoInput {
    const NAME: &'static str = "mcp-no-input";
    const DESCRIPTION: &'static str = "Read-only. Takes no input.";
    type Input = ();
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::MCP
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &()) -> Decision {
        Decision::Allow
    }

    async fn run(&self, _cx: &Invocation<User>, _input: ()) -> Result<CountOutput, DomainError> {
        Ok(CountOutput { count: 0 })
    }
}

/// On `mcp`, with an optional object as input: its schema is not of type `object`, so it is no
/// MCP tool, yet it accepts the object `tools/call` sends.
struct McpMaybeName;

impl Capability<User> for McpMaybeName {
    const NAME: &'static str = "mcp-maybe-name";
    const DESCRIPTION: &'static str = "Read-only. Counts the letters of an optional name.";
    type Input = Option<NameInput>;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::MCP
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &Option<NameInput>) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        input: Option<NameInput>,
    ) -> Result<CountOutput, DomainError> {
        let count = input.map_or(0, |input| input.name.len() as i64);
        Ok(CountOutput { count })
    }
}

/// On `mcp`, with an output that is a list, not an object.
struct McpNames;

impl Capability<User> for McpNames {
    const NAME: &'static str = "mcp-names";
    const DESCRIPTION: &'static str = "Read-only. Returns its input name twice.";
    type Input = NameInput;
    type Output = Vec<String>;

    fn surfaces() -> Surfaces {
        Surfaces::MCP
    }

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        input: NameInput,
    ) -> Result<Vec<String>, DomainError> {
        Ok(vec![input.name.clone(), input.name])
    }
}

/// Mutating, on every surface: it keeps the default `surfaces()`.
struct DefaultWrite;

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
        Ok(CountOutput { count: 0 })
    }
}

/// Read-only, on every surface.
struct DefaultRead;

impl Capability<User> for DefaultRead {
    const NAME: &'static str = "default-read";
    const DESCRIPTION: &'static str = "Read-only. Keeps the default surfaces.";
    type Input = NameInput;
    type Output = CountOutput;

    fn mutates() -> bool {
        false
    }

    async fn authorize(&self, _cx: &Invocation<User>, _input: &NameInput) -> Decision {
        Decision::Allow
    }

    async fn run(
        &self,
        _cx: &Invocation<User>,
        _input: NameInput,
    ) -> Result<CountOutput, DomainError> {
        Ok(CountOutput { count: 0 })
    }
}

/// Mutating, on every surface, with an input that is not an object: `tools/list` leaves it out,
/// and `tools/call` reaches it by name but never runs it, since `()` takes no object.
struct DefaultNoInput;

impl Capability<User> for DefaultNoInput {
    const NAME: &'static str = "default-no-input";
    const DESCRIPTION: &'static str = "Mutating. Takes no input.";
    type Input = ();
    type Output = CountOutput;

    async fn authorize(&self, _cx: &Invocation<User>, _input: &()) -> Decision {
        Decision::Allow
    }

    async fn run(&self, _cx: &Invocation<User>, _input: ()) -> Result<CountOutput, DomainError> {
        Ok(CountOutput { count: 0 })
    }
}

/// One token per caller, for user 1.
struct Tokens {
    mcp: String,
    cli: String,
    http: String,
    expired: String,
}

/// An app with `mcp-echo`, `mcp-count` and `ref-echo` (http and cli only), its env replaced.
fn app(env: &[(&str, &str)]) -> (Application, Arc<Probe>, Tokens) {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(McpEcho(probe.clone()))
        .add(McpCount(probe.clone()))
        .add(RefEcho(probe.clone()));
    let issued = provider.in_memory_tokens();
    let tokens = Tokens {
        mcp: issued.issue(user(1), "mcp", None),
        cli: issued.issue(user(1), "cli", None),
        http: issued.issue(user(1), "http", None),
        expired: issued.issue(
            user(1),
            "mcp",
            Some(SystemTime::now() - Duration::from_secs(1)),
        ),
    };
    let app = Application::configure()
        .replace_env(env.iter().copied().collect::<Env>())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    (app, probe, tokens)
}

/// An app with `provider` on the default env.
fn boot(provider: CapabilitiesServiceProvider<User>) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

async fn rpc(app: &Application, token: &str, message: Value) -> TestResponse {
    app.post(MCP).token(token).json(message).await
}

/// The `result` of a JSON-RPC answer, after checking the envelope.
async fn result(app: &Application, token: &str, id: Value, method: &str, params: Value) -> Value {
    let response = rpc(
        app,
        token,
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
    )
    .await;
    let body = response.json();
    assert_eq!(response.status(), 200, "{method}: {body}");
    assert_eq!(body["jsonrpc"], "2.0", "{body}");
    assert_eq!(body["id"], id, "{body}");
    assert!(body.get("error").is_none(), "{body}");
    body["result"].clone()
}

async fn call(app: &Application, token: &str, name: &str, arguments: Value) -> Value {
    result(
        app,
        token,
        json!(1),
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await
}

/// The JSON-RPC `error` of an answer with the given HTTP status.
async fn rpc_error(app: &Application, token: &str, body: &str, status: u16) -> Value {
    let response = app
        .post(MCP)
        .token(token)
        .header("content-type", "application/json")
        .body(body.to_string())
        .await;
    let answer = response.json();
    assert_eq!(response.status(), status, "{body}: {answer}");
    assert_eq!(answer["jsonrpc"], "2.0", "{answer}");
    assert!(answer.get("result").is_none(), "{answer}");
    answer
}

// ---------------------------------------------------------------------------------------------
// Surfaces, callers and config.
// ---------------------------------------------------------------------------------------------

#[test]
fn the_mcp_surface_and_caller_exist_with_the_feature() {
    assert_eq!(Caller::Mcp.as_str(), "mcp");
    assert_eq!(Caller::Mcp.to_string(), "mcp");
    assert_eq!(Caller::Mcp.surface(), Surfaces::MCP);
    assert_eq!(serde_json::to_value(Caller::Mcp).unwrap(), "mcp");
    assert_eq!(Caller::from_token_value("mcp"), Some(Caller::Mcp));
    assert_eq!(Caller::from_token_value("MCP"), None);
    assert_eq!(Caller::from_token_value("cli"), Some(Caller::Cli));
}

#[test]
fn every_surface_includes_mcp_and_config_names_it_after_job() {
    assert!(Surfaces::all().contains(Surfaces::MCP));
    let all = Surfaces::WEB
        | Surfaces::HTTP
        | Surfaces::CLI
        | Surfaces::ARTISAN
        | Surfaces::JOB
        | Surfaces::MCP;
    let names = vec!["web", "http", "cli", "artisan", "job", "mcp"];
    // `agent` follows `mcp` when both features are on.
    #[cfg(feature = "agent")]
    let (all, names) = (all | Surfaces::AGENT, [names, vec!["agent"]].concat());
    let known = if cfg!(feature = "agent") {
        "web, http, cli, artisan, job, mcp and agent"
    } else {
        "web, http, cli, artisan, job and mcp"
    };
    assert_eq!(Surfaces::all(), all);
    assert_eq!(Surfaces::all().names(), names);
    assert_eq!(Surfaces::from_names(["mcp"]).unwrap(), Surfaces::MCP);
    assert_eq!(RegistryConfig::default().surfaces, names);
    assert_eq!(
        CapabilitiesConfig::from_env(&Env::default()).surfaces,
        names
    );
    assert_eq!(
        Surfaces::from_names(["ftp"]).unwrap_err().to_string(),
        format!("unknown surface \"ftp\" in config; known surfaces are {known}")
    );
}

#[test]
fn a_capability_named_mcp_fails_boot() {
    let error = RegistryBuilder::<User>::new()
        .add(Mcp)
        .build(&RegistryConfig::default())
        .err()
        .unwrap();
    assert_eq!(error, BootError::ReservedName("mcp".to_string()));
}

// ---------------------------------------------------------------------------------------------
// Tokens.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_in_memory_resolver_resolves_an_mcp_row_as_the_mcp_caller() {
    let resolver = InMemoryTokenResolver::<User>::new();
    let token = resolver.issue(user(3), "mcp", None);
    let (found, caller) = resolver.resolve(&token).await.unwrap().unwrap();
    assert_eq!(found.id, 3);
    assert_eq!(caller, Caller::Mcp);
}

/// An app whose provider stores tokens on a fake Db and finds users 1 and 2.
fn sql_app() -> (Application, Arc<Probe>, Arc<FakeDb>) {
    let probe = Arc::new(Probe::default());
    let db = FakeDb::new(Dialect::Sqlite);
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(McpEcho(probe.clone()))
        .sql(
            db.clone() as Arc<dyn Db>,
            FakeUsers::with(&[1, 2]) as Arc<dyn UserLoader<User>>,
        );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    (app, probe, db)
}

#[tokio::test]
async fn capabilities_token_issues_an_mcp_row() {
    let (app, _, db) = sql_app();
    db.reply([Reply::Affected(1), Reply::Rows(vec![vec![int(9)]])]);
    let result = app
        .command("capabilities:token 1 --name=claude --caller=mcp")
        .await;
    result.assert_successful();
    let token = result.output().trim().to_string();
    let insert = &db.sent()[0];
    assert_eq!(insert.params[2], SqlValue::Text("mcp".into()));
    assert_eq!(insert.params[3], SqlValue::Text(hash_token(&token)));
}

#[tokio::test]
async fn capabilities_token_names_mcp_among_the_callers() {
    let (app, _, db) = sql_app();
    let result = app
        .command("capabilities:token 1 --name=x --caller=web")
        .await;
    result
        .assert_failed()
        .assert_error_output_contains("cli, http or mcp");
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn the_sql_resolver_resolves_an_mcp_row_and_it_works_at_mcp() {
    let (app, probe, db) = sql_app();
    let token = "b".repeat(64);
    db.reply([Reply::Rows(vec![vec![
        SqlValue::Text("1".into()),
        SqlValue::Text("mcp".into()),
        SqlValue::Null,
    ]])]);
    let answer = call(&app, &token, "mcp-echo", json!({ "message": "hi" })).await;
    assert_eq!(answer["structuredContent"], json!({ "message": "hi" }));
    assert_eq!(
        db.sent()[0].params,
        vec![SqlValue::Text(hash_token(&token))]
    );
    assert_eq!(probe.runs("mcp-echo"), 1);
}

#[tokio::test]
async fn the_sql_issue_names_mcp_among_the_callers() {
    let db = FakeDb::new(Dialect::Sqlite);
    let tokens = laravel_capabilities::sql::SqlTokens::<User>::new(
        db.clone() as Arc<dyn Db>,
        FakeUsers::with(&[1]) as Arc<dyn UserLoader<User>>,
    );
    let error = tokens.issue("1", "n", "web", None).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "A token's caller must be cli, http or mcp, not \"web\"."
    );
}

// ---------------------------------------------------------------------------------------------
// Authentication and methods at /mcp.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn mcp_answers_401_before_json_rpc_without_an_mcp_token() {
    let (app, probe, tokens) = app(&[]);
    let call = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "mcp-count", "arguments": { "name": "a" } }
    });
    for (label, token) in [
        ("unknown", "nope"),
        ("expired", tokens.expired.as_str()),
        ("cli", tokens.cli.as_str()),
        ("http", tokens.http.as_str()),
    ] {
        let response = rpc(&app, token, call.clone()).await;
        assert_eq!(response.status(), 401, "{label}");
        assert_eq!(
            response.header("www-authenticate"),
            Some("Bearer"),
            "{label}"
        );
        let body = response.json();
        assert_eq!(body["error"]["code"], "unauthenticated", "{label}: {body}");
        assert_eq!(body["error"]["message"], "Authentication required.");
        assert!(body.get("jsonrpc").is_none(), "{label}: {body}");
    }
    let missing = app.post(MCP).json(call).await;
    assert_eq!(missing.status(), 401);
    // A malformed body never reaches the parser without a token.
    let malformed = app
        .post(MCP)
        .header("content-type", "application/json")
        .body("{bad")
        .await;
    assert_eq!(malformed.status(), 401);
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn get_and_delete_on_mcp_answer_405_and_never_describe() {
    let (app, _, tokens) = app(&[]);
    for response in [
        app.get(MCP).token(&tokens.mcp).await,
        app.delete(MCP).token(&tokens.mcp).await,
        app.get(MCP).token(&tokens.cli).await,
        app.get(MCP).await,
    ] {
        assert_eq!(response.status(), 405, "{}", response.text());
        assert_eq!(response.header("allow"), Some("POST"));
        assert!(!response.text().contains("\"ok\""), "{}", response.text());
    }
}

#[tokio::test]
async fn the_mcp_server_reads_the_bearer_header_as_the_http_api_does() {
    let (app, _, tokens) = app(&[]);
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    for header in [
        format!("bearer {}", tokens.mcp),
        format!("BEARER {}", tokens.mcp),
        format!("Bearer   {}  ", tokens.mcp),
        format!("Bearer\t{}", tokens.mcp),
    ] {
        let response = app
            .post(MCP)
            .header("authorization", &header)
            .json(ping.clone())
            .await;
        assert_eq!(response.status(), 200, "{header:?}: {}", response.text());
    }
    for header in [
        "Bearer".to_string(),
        "Bearer   ".to_string(),
        format!("Basic {}", tokens.mcp),
        tokens.mcp.clone(),
    ] {
        let response = app
            .post(MCP)
            .header("authorization", &header)
            .json(ping.clone())
            .await;
        assert_eq!(response.status(), 401, "{header:?}: {}", response.text());
    }
}

/// A token store that is down: every lookup fails.
struct DownTokens;

impl TokenResolver<User> for DownTokens {
    fn resolve<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<ResolvedToken<User>>, StoreError>> {
        Box::pin(async { Err(StoreError::new("db down")) })
    }
}

#[tokio::test]
async fn a_failing_token_store_at_mcp_is_internal_and_reaches_no_json_rpc() {
    let probe = Arc::new(Probe::default());
    let app = boot(
        CapabilitiesServiceProvider::<User>::new()
            .add(McpCount(probe.clone()))
            .tokens(Arc::new(DownTokens)),
    );
    let response = rpc(
        &app,
        "any",
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "mcp-count", "arguments": { "name": "a" } }
        }),
    )
    .await;
    assert_eq!(response.status(), 500);
    let body = response.json();
    assert_eq!(body["error"]["code"], "internal", "{body}");
    assert!(
        !body.to_string().contains("db down"),
        "store details stay in the log: {body}"
    );
    assert!(body.get("jsonrpc").is_none(), "{body}");
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn initialize_echoes_a_supported_protocol_version_and_names_the_server() {
    let (app, _, tokens) = app(&[]);
    for (asked, answered) in [
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2025-06-18"),
    ] {
        let answer = result(
            &app,
            &tokens.mcp,
            json!("init-1"),
            "initialize",
            json!({
                "protocolVersion": asked,
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1" }
            }),
        )
        .await;
        assert_eq!(answer["protocolVersion"], answered, "{answer}");
        assert_eq!(answer["capabilities"], json!({ "tools": {} }));
        assert_eq!(answer["serverInfo"]["name"], "laravel-capabilities");
        assert_eq!(answer["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    }
}

#[tokio::test]
async fn ping_answers_an_empty_result() {
    let (app, _, tokens) = app(&[]);
    assert_eq!(
        result(&app, &tokens.mcp, json!(7), "ping", json!({})).await,
        json!({})
    );
}

#[tokio::test]
async fn a_notification_or_a_response_is_accepted_with_no_body() {
    let (app, probe, tokens) = app(&[]);
    for message in [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 4, "result": {} }),
    ] {
        let response = rpc(&app, &tokens.mcp, message.clone()).await;
        assert_eq!(response.status(), 202, "{message}");
        assert_eq!(response.text(), "", "{message}");
    }
    // A tools/call with no id is a notification: accepted, and the tool never runs.
    let unanswered = json!({
        "jsonrpc": "2.0", "method": "tools/call",
        "params": { "name": "mcp-count", "arguments": { "name": "a" } }
    });
    let response = rpc(&app, &tokens.mcp, unanswered).await;
    assert_eq!(response.status(), 202);
    assert_eq!(response.text(), "");
    assert_eq!(probe.runs("mcp-count"), 0);
}

#[tokio::test]
async fn tools_list_names_only_mcp_capabilities_and_offers_a_key_to_mutating_ones() {
    let (app, _, tokens) = app(&[]);
    let answer = result(&app, &tokens.mcp, json!(2), "tools/list", json!({})).await;
    let tools = answer["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["mcp-echo", "mcp-count"], "ref-echo is not on mcp");

    let echo = &tools[0];
    assert_eq!(echo["description"], "Read-only. Returns its input.");
    assert_eq!(echo["inputSchema"]["type"], "object");
    assert!(echo["inputSchema"]["properties"]["message"].is_object());
    assert!(
        echo["inputSchema"]["properties"]
            .get("idempotency_key")
            .is_none()
    );

    let count = &tools[1];
    let key = &count["inputSchema"]["properties"]["idempotency_key"];
    assert_eq!(key["type"], "string", "{count}");
    assert_eq!(key["pattern"], "^[A-Za-z0-9._:-]{1,128}$");
    let required = count["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("name")));
    assert!(!required.contains(&json!("idempotency_key")), "{count}");
}

#[tokio::test]
async fn tools_call_runs_the_pipeline_as_mcp_and_answers_text_and_structured_content() {
    let (app, probe, tokens) = app(&[]);
    // Installs the recorder before the call, so the call's audit line is kept.
    let before = Log::audits().len();
    let answer = call(&app, &tokens.mcp, "mcp-echo", json!({ "message": "hello" })).await;
    assert_eq!(answer["structuredContent"], json!({ "message": "hello" }));
    assert_eq!(answer["content"][0]["type"], "text");
    let text: Value = serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, json!({ "message": "hello" }));
    assert!(answer.get("isError").is_none() || answer["isError"] == false);
    assert_eq!(probe.runs("mcp-echo"), 1);

    let audits = Log::audits();
    assert_eq!(audits.len(), before + 1);
    let audit = audits.last().expect("an audit line");
    assert_eq!(audit.str_field("caller"), Some("mcp"));
}

#[tokio::test]
async fn tools_call_with_the_same_key_twice_runs_once_and_replays() {
    let (app, probe, tokens) = app(&[]);
    let arguments = json!({ "name": "a", "idempotency_key": "retry-1" });
    let first = call(&app, &tokens.mcp, "mcp-count", arguments.clone()).await;
    let second = call(&app, &tokens.mcp, "mcp-count", arguments).await;
    assert_eq!(first["structuredContent"], json!({ "count": 1 }));
    assert_eq!(second["structuredContent"], json!({ "count": 1 }));
    assert_eq!(probe.runs("mcp-count"), 1);

    let reused = call(
        &app,
        &tokens.mcp,
        "mcp-count",
        json!({ "name": "b", "idempotency_key": "retry-1" }),
    )
    .await;
    assert_eq!(reused["isError"], true, "{reused}");
    let error: Value =
        serde_json::from_str(reused["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["code"], "conflict");
    assert_eq!(probe.runs("mcp-count"), 1);
}

#[tokio::test]
async fn tools_call_without_a_key_runs_every_time() {
    let (app, probe, tokens) = app(&[]);
    for expected in 1..=2 {
        let answer = call(&app, &tokens.mcp, "mcp-count", json!({ "name": "a" })).await;
        assert_eq!(answer["structuredContent"], json!({ "count": expected }));
    }
    assert_eq!(probe.runs("mcp-count"), 2);
}

/// The code, message and violations a failed tool call carries in its text.
fn failure(answer: &Value) -> Value {
    assert_eq!(answer["isError"], true, "{answer}");
    assert_eq!(answer["content"][0]["type"], "text");
    assert!(answer.get("structuredContent").is_none(), "{answer}");
    serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn a_failed_call_is_an_is_error_tool_result() {
    let (app, probe, tokens) = app(&[]);
    let forbidden = failure(&call(&app, &tokens.mcp, "ref-echo", json!({ "message": "x" })).await);
    assert_eq!(forbidden["code"], "forbidden");
    assert_eq!(
        forbidden["message"],
        "Capability \"ref-echo\" is not available on the mcp surface."
    );

    let missing = failure(&call(&app, &tokens.mcp, "nope", json!({})).await);
    assert_eq!(missing["code"], "not_found");

    let invalid = failure(&call(&app, &tokens.mcp, "mcp-echo", json!({ "message": 1 })).await);
    assert_eq!(invalid["code"], "validation_failed");
    assert!(
        invalid["violations"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );

    probe.deny("mcp-echo");
    let denied = failure(&call(&app, &tokens.mcp, "mcp-echo", json!({ "message": "x" })).await);
    assert_eq!(denied["code"], "forbidden");
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn tools_call_without_arguments_validates_an_empty_object() {
    let (app, _, tokens) = app(&[]);
    let answer = result(
        &app,
        &tokens.mcp,
        json!(1),
        "tools/call",
        json!({ "name": "mcp-echo" }),
    )
    .await;
    assert_eq!(failure(&answer)["code"], "validation_failed");
}

#[tokio::test]
async fn bad_json_rpc_answers_its_error_codes() {
    let (app, _, tokens) = app(&[]);
    let parse = rpc_error(&app, &tokens.mcp, "{bad", 400).await;
    assert_eq!(parse["error"]["code"], -32700, "{parse}");
    assert_eq!(parse["id"], Value::Null);

    for invalid in [
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
        r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
        r#"{"id":1,"method":"ping"}"#,
        r#""ping""#,
    ] {
        let answer = rpc_error(&app, &tokens.mcp, invalid, 400).await;
        assert_eq!(answer["error"]["code"], -32600, "{invalid}: {answer}");
    }

    let unknown = rpc_error(
        &app,
        &tokens.mcp,
        r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#,
        200,
    )
    .await;
    assert_eq!(unknown["error"]["code"], -32601, "{unknown}");
    assert_eq!(unknown["id"], 5);

    for params in [
        r#"[]"#,
        r#"{}"#,
        r#"{"name":1}"#,
        r#"{"name":"mcp-echo","arguments":[]}"#,
    ] {
        let body = format!(r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{params}}}"#);
        let answer = rpc_error(&app, &tokens.mcp, &body, 200).await;
        assert_eq!(answer["error"]["code"], -32602, "{params}: {answer}");
        assert_eq!(answer["id"], 6);
    }
}

// ---------------------------------------------------------------------------------------------
// The HTTP API and the routes.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_mcp_token_is_unauthenticated_on_every_http_api_route() {
    let (app, probe, tokens) = app(&[]);
    for response in [
        app.get("/api/capabilities").token(&tokens.mcp).await,
        app.get("/api/capabilities/health").token(&tokens.mcp).await,
        app.get("/api/capabilities/mcp-echo")
            .token(&tokens.mcp)
            .await,
        app.post("/api/capabilities/mcp-echo")
            .token(&tokens.mcp)
            .json(json!({ "message": "x" }))
            .await,
        // Answered before the body is read, so a malformed one is not a validation failure.
        app.post("/api/capabilities/mcp-echo")
            .token(&tokens.mcp)
            .header("content-type", "application/json")
            .body("{bad")
            .await,
    ] {
        let body = response.json();
        assert_eq!(response.status(), 401, "{body}");
        assert_eq!(body["error"]["code"], "unauthenticated");
        assert_eq!(body["error"]["message"], "Authentication required.");
    }
    assert_eq!(probe.total_runs(), 0);

    let http = app
        .post("/api/capabilities/mcp-echo")
        .token(&tokens.http)
        .json(json!({ "message": "x" }))
        .await;
    assert_eq!(http.status(), 200, "{}", http.json());
}

#[tokio::test]
async fn mcp_is_served_with_http_and_cli_off_and_the_nine_routes_are_not() {
    let (app, _, tokens) = app(&[("CAPABILITIES_SURFACES", "artisan,mcp")]);
    app.boot().await.expect("boots");
    let answer = result(&app, &tokens.mcp, json!(1), "tools/list", json!({})).await;
    assert_eq!(answer["tools"][0]["name"], "mcp-echo");
    assert_eq!(
        app.get("/api/capabilities")
            .token(&tokens.cli)
            .await
            .status(),
        404
    );
    assert_eq!(
        app.post("/api/capabilities/mcp-echo")
            .token(&tokens.cli)
            .json(json!({ "message": "x" }))
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn mcp_is_served_under_the_configured_prefix() {
    let (app, _, tokens) = app(&[("CAPABILITIES_PREFIX", "ops/caps")]);
    let response = app
        .post("/api/ops/caps/mcp")
        .token(&tokens.mcp)
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .await;
    assert_eq!(response.status(), 200, "{}", response.text());
    assert_eq!(response.json()["result"], json!({}));
}

#[tokio::test]
async fn without_the_mcp_surface_there_is_no_mcp_server() {
    let (app, probe, tokens) = app(&[("CAPABILITIES_SURFACES", "http,cli")]);
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    // The path falls to invoke, which knows no capability named `mcp`.
    let cli = rpc(&app, &tokens.cli, ping.clone()).await;
    assert_eq!(cli.status(), 404, "{}", cli.text());
    assert_eq!(cli.json()["error"]["code"], "not_found");
    let mcp = rpc(&app, &tokens.mcp, ping).await;
    assert_eq!(mcp.status(), 401, "{}", mcp.text());
    assert_eq!(mcp.json()["error"]["code"], "unauthenticated");
    assert!(mcp.json().get("jsonrpc").is_none());

    let (app, _, tokens) = app_without_mcp_surface();
    let list = rpc(
        &app,
        &tokens.mcp,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
    )
    .await;
    assert_eq!(list.status(), 404, "{}", list.text());
    assert_eq!(probe.total_runs(), 0);
}

/// An app with only `artisan` on: neither the nine routes nor the MCP server.
fn app_without_mcp_surface() -> (Application, Arc<Probe>, Tokens) {
    app(&[("CAPABILITIES_SURFACES", "artisan")])
}

#[tokio::test]
async fn a_capability_whose_input_is_not_an_object_is_no_tool() {
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(McpNoInput)
        .add(McpNames);
    let tokens = provider.in_memory_tokens();
    let token = tokens.issue(user(1), "mcp", None);
    let app = boot(provider);
    let answer = result(&app, &token, json!(1), "tools/list", json!({})).await;
    let tools = answer["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["mcp-names"], "{answer}");
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }
}

#[tokio::test]
async fn tools_call_runs_an_unlisted_capability_only_when_its_schema_takes_an_object() {
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(McpNoInput)
        .add(McpMaybeName);
    let tokens = provider.in_memory_tokens();
    let token = tokens.issue(user(1), "mcp", None);
    let app = boot(provider);
    let listed = result(&app, &token, json!(1), "tools/list", json!({})).await;
    assert_eq!(listed["tools"], json!([]), "{listed}");

    // `tools/call` always sends an object, which `()` refuses before `authorize` or `run`.
    for arguments in [json!({}), Value::Null] {
        let refused = failure(&call(&app, &token, "mcp-no-input", arguments).await);
        assert_eq!(refused["code"], "validation_failed", "{refused}");
    }
    let bare = result(
        &app,
        &token,
        json!(1),
        "tools/call",
        json!({ "name": "mcp-no-input" }),
    )
    .await;
    assert_eq!(failure(&bare)["code"], "validation_failed", "{bare}");

    // An optional object accepts it, so it runs by name although no list shows it.
    let ran = call(&app, &token, "mcp-maybe-name", json!({ "name": "abc" })).await;
    assert_eq!(ran["isError"], false, "{ran}");
    assert_eq!(ran["structuredContent"], json!({ "count": 3 }), "{ran}");
}

#[tokio::test]
async fn an_output_that_is_not_an_object_is_text_alone() {
    let provider = CapabilitiesServiceProvider::<User>::new().add(McpNames);
    let tokens = provider.in_memory_tokens();
    let token = tokens.issue(user(1), "mcp", None);
    let app = boot(provider);
    let answer = call(&app, &token, "mcp-names", json!({ "name": "a" })).await;
    assert_eq!(answer["isError"], false, "{answer}");
    assert!(answer.get("structuredContent").is_none(), "{answer}");
    let text = answer["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!(["a", "a"])
    );
}

// ---------------------------------------------------------------------------------------------
// The boot warning for tools on MCP by default.
// ---------------------------------------------------------------------------------------------

/// The `capabilities` field of each warning that mounting a provider with the `default-*`
/// capabilities and `mcp-count` writes, for `surfaces` in config.
fn default_tool_warnings(surfaces: &[&str]) -> Vec<String> {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(DefaultWrite)
        .add(DefaultRead)
        .add(DefaultNoInput)
        .add(McpCount(probe));
    let before = Log::warnings().len();
    provider
        .mount(&CapabilitiesConfig {
            surfaces: surfaces.iter().map(|name| name.to_string()).collect(),
            ..CapabilitiesConfig::default()
        })
        .unwrap();
    Log::warnings()[before..]
        .iter()
        .filter_map(|line| line.str_field("capabilities").map(str::to_owned))
        .collect()
}

#[test]
fn boot_warns_about_each_tool_on_mcp_only_by_default() {
    // Read-only or not, listed or not, each capability that keeps the default is named, since
    // it is on `mcp` and `tools/call` takes any name; `default-no-input` is named although
    // `tools/call` cannot run it. `mcp-count` lists `mcp` itself, so it is not named.
    assert_eq!(
        default_tool_warnings(&["web", "http", "cli", "artisan", "job", "mcp"]),
        ["default-write, default-read, default-no-input"]
    );
}

#[test]
fn boot_does_not_warn_when_config_leaves_mcp_off() {
    assert!(default_tool_warnings(&["http", "cli"]).is_empty());
}

// ---------------------------------------------------------------------------------------------
// MCP and agent stay apart when both are compiled.
// ---------------------------------------------------------------------------------------------

/// Read-only, on `agent` alone.
#[cfg(feature = "agent")]
struct AgentOnly(Arc<Probe>);

#[cfg(feature = "agent")]
impl Capability<User> for AgentOnly {
    const NAME: &'static str = "agent-only";
    const DESCRIPTION: &'static str = "Read-only. On agent alone.";
    type Input = MessageInput;
    type Output = MessageOutput;

    fn surfaces() -> Surfaces {
        Surfaces::AGENT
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

#[cfg(feature = "agent")]
#[tokio::test]
async fn an_agent_only_capability_is_no_mcp_tool_and_tools_call_refuses_it() {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(AgentOnly(probe.clone()))
        .add(McpEcho(probe.clone()));
    let token = provider.in_memory_tokens().issue(user(1), "mcp", None);
    let app = boot(provider);
    let answer = result(&app, &token, json!(2), "tools/list", json!({})).await;
    let names: Vec<&str> = answer["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["mcp-echo"]);
    let forbidden = failure(&call(&app, &token, "agent-only", json!({ "message": "hi" })).await);
    assert_eq!(forbidden["code"], "forbidden");
    assert_eq!(
        forbidden["message"],
        "Capability \"agent-only\" is not available on the mcp surface."
    );
    assert_eq!(probe.total_runs(), 0);
}
