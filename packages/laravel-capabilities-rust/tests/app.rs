//! The provider in a real Laravel for Rust app: registered with `with_providers`, booted by the
//! framework, and served by the app's own router.

mod common;

use std::sync::Arc;

use laravel::Application;
use laravel::config::Env;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests, RunsJobs};
use laravel_capabilities::prelude::*;
use laravel_capabilities::sql::{Db, Dialect, SqlValue, UserLoader};
use laravel_capabilities::{
    CapabilitiesServiceProvider, CapabilityBus, CapabilityJob, ErrorCode, hash_token,
};
use serde_json::json;

use common::fake_db::{FakeDb, FakeUsers, Reply, int};
use common::log::Log;
use common::{CountOutput, NameInput, Probe, RefCreate, RefEcho, User, create_body, user};

/// An app with the provider registered, its env replaced by `env`, and a cli token issued.
fn app(env: &[(&str, &str)]) -> (Application, Arc<Probe>, String) {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .add(RefCreate(probe.clone()));
    let token = provider.in_memory_tokens().issue(user(1), "cli", None);
    let app = Application::configure()
        .replace_env(env.iter().copied().collect::<Env>())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    (app, probe, token)
}

#[tokio::test]
async fn an_app_serves_invoke_through_its_router_and_runs_the_capability_once() {
    let (app, probe, token) = app(&[]);
    let response = app
        .post("/api/capabilities/ref-create")
        .token(&token)
        .json(create_body())
        .await;
    let body = response.json();
    assert_eq!(response.status(), 200, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["meta"]["capability"], "ref-create");
    assert_eq!(probe.runs("ref-create"), 1);
}

#[tokio::test]
async fn an_app_serves_describe_and_health() {
    let (app, _, token) = app(&[]);
    for (uri, check) in [
        ("/api/capabilities/ref-echo", "name"),
        ("/api/capabilities/health", "api_version"),
    ] {
        let response = app.get(uri).token(&token).await;
        let body = response.json();
        assert_eq!(response.status(), 200, "{uri} {body}");
        assert!(body["data"].get(check).is_some(), "{uri} {body}");
    }
    assert_eq!(
        app.get("/api/capabilities/ref-echo").await.json()["error"]["code"],
        "unauthenticated"
    );
}

#[tokio::test]
async fn an_app_answers_a_malformed_invoke_body_validation_failed() {
    let (app, probe, token) = app(&[]);
    let response = app
        .post("/api/capabilities/ref-create")
        .token(&token)
        .header("content-type", "application/json")
        .body("{bad")
        .await;
    let body = response.json();
    assert_eq!(response.status(), 422, "{body}");
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_eq!(
        body["error"]["violations"],
        json!([{ "field": "body", "message": "invalid_json" }])
    );
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn an_app_serves_the_routes_under_the_configured_prefix() {
    let (app, _, token) = app(&[("CAPABILITIES_PREFIX", "ops/caps")]);
    let response = app.get("/api/ops/caps/health").token(&token).await;
    assert_eq!(response.status(), 200, "{}", response.json());
    assert_eq!(
        app.get("/api/capabilities/health")
            .token(&token)
            .await
            .status(),
        404
    );
}

/// The nine routes the provider registers, with a body for each POST.
const NINE_ROUTES: [(&str, &str); 9] = [
    ("GET", "/api/capabilities"),
    ("GET", "/api/capabilities/health"),
    ("POST", "/api/capabilities/auth/token"),
    ("POST", "/api/capabilities/auth/device"),
    ("GET", "/api/capabilities/auth/callback"),
    ("POST", "/api/capabilities/approvals/1/accept"),
    ("POST", "/api/capabilities/approvals/1/reject"),
    ("GET", "/api/capabilities/ref-echo"),
    ("POST", "/api/capabilities/ref-echo"),
];

#[tokio::test]
async fn an_app_registers_the_nine_routes_and_each_answers_the_api_envelope() {
    let (app, _, token) = app(&[]);
    for (method, uri) in NINE_ROUTES {
        let response = match method {
            "GET" => app.get(uri).token(&token).await,
            _ => app.post(uri).token(&token).json(json!({})).await,
        };
        // A route the router does not know answers no envelope.
        let body: serde_json::Value = serde_json::from_str(&response.text())
            .unwrap_or_else(|_| panic!("{method} {uri}: {}", response.text()));
        assert!(body.get("ok").is_some(), "{method} {uri}: {body}");
    }
}

#[tokio::test]
async fn an_app_serves_the_routes_under_its_own_api_prefix() {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new().add(RefEcho(probe));
    let token = provider.in_memory_tokens().issue(user(1), "cli", None);
    let app = Application::configure()
        .replace_env(Env::default())
        .with_routing(|routing, _| {
            routing.api_prefix("/v2");
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let response = app.get("/v2/capabilities/health").token(&token).await;
    assert_eq!(response.status(), 200, "{}", response.text());
    assert_eq!(
        app.get("/api/capabilities/health")
            .token(&token)
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn an_app_with_neither_http_nor_cli_registers_no_route() {
    let (app, _, token) = app(&[("CAPABILITIES_SURFACES", "artisan")]);
    app.boot().await.expect("boots");
    for (method, uri) in NINE_ROUTES {
        let response = match method {
            "GET" => app.get(uri).token(&token).await,
            _ => app.post(uri).token(&token).json(json!({})).await,
        };
        assert_eq!(response.status(), 404, "{method} {uri}");
    }
}

#[tokio::test]
async fn an_app_with_an_unknown_surface_fails_to_boot() {
    let (app, _, _) = app(&[("CAPABILITIES_SURFACES", "http,sms")]);
    let error = app.boot().await.expect_err("boot fails");
    assert!(error.to_string().contains("sms"), "{error}");
}

// ---------------------------------------------------------------------------------------------
// The console commands, the daily prune and the bus in the container, on a fake Db.
// ---------------------------------------------------------------------------------------------

/// Mutating, and only on the artisan surface: what `capabilities:run` can reach.
struct OpsCount(Arc<Probe>);

impl Capability<User> for OpsCount {
    const NAME: &'static str = "ops-count";
    const DESCRIPTION: &'static str = "Mutating. Artisan only.";
    type Input = NameInput;
    type Output = CountOutput;

    fn surfaces() -> Surfaces {
        Surfaces::ARTISAN
    }

    async fn authorize(&self, cx: &Invocation<User>, _input: &NameInput) -> Decision {
        (cx.caller() == Caller::Artisan && !self.0.denies(Self::NAME)).into()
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

/// An app whose provider stores tokens and idempotency rows on `db` and finds users 1 and 2.
fn sql_app(dialect: Dialect) -> (Application, Arc<Probe>, Arc<FakeDb>, Arc<FakeUsers>) {
    sql_app_with(dialect, &[])
}

/// [`sql_app`] with `env` in place of the default env.
fn sql_app_with(
    dialect: Dialect,
    env: &[(&str, &str)],
) -> (Application, Arc<Probe>, Arc<FakeDb>, Arc<FakeUsers>) {
    let probe = Arc::new(Probe::default());
    let db = FakeDb::new(dialect);
    let users = FakeUsers::with(&[1, 2]);
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .add(RefCreate(probe.clone()))
        .add(OpsCount(probe.clone()))
        .sql(
            db.clone() as Arc<dyn Db>,
            users.clone() as Arc<dyn UserLoader<User>>,
        );
    let app = Application::configure()
        .replace_env(env.iter().copied().collect::<Env>())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    (app, probe, db, users)
}

/// The wall clock in unix seconds, as the token command reads it.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64
}

/// An app with the provider and no `sql`: in-memory tokens and idempotency rows.
fn memory_app() -> (Application, Arc<Probe>) {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .add(OpsCount(probe.clone()));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    (app, probe)
}

#[tokio::test]
async fn capabilities_token_prints_a_new_token_once_and_stores_only_its_hash() {
    let (app, _, db, users) = sql_app(Dialect::Sqlite);
    db.reply([Reply::Affected(1), Reply::Rows(vec![vec![int(7)]])]);
    let result = app.command("capabilities:token 1 --name=laptop").await;
    result.assert_successful();
    let token = result.output().trim().to_string();
    assert_eq!(token.len(), 64, "{token}");
    assert!(
        token.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{token}"
    );
    assert_eq!(result.output().matches(&token).count(), 1);
    assert!(!result.error_output().contains(&token));
    assert!(
        result.error_output().contains('7'),
        "{}",
        result.error_output()
    );
    let insert = &db.sent()[0];
    assert!(
        insert.sql.starts_with("INSERT INTO capability_tokens"),
        "{}",
        insert.sql
    );
    assert_eq!(insert.params[0], SqlValue::Text("1".into()));
    assert_eq!(insert.params[1], SqlValue::Text("laptop".into()));
    assert_eq!(insert.params[2], SqlValue::Text("cli".into()));
    assert_eq!(insert.params[3], SqlValue::Text(hash_token(&token)));
    assert_eq!(insert.params[4], SqlValue::Null);
    assert!(!insert.params.contains(&SqlValue::Text(token.clone())));
    assert_eq!(users.lookups(), vec!["1".to_string()]);
    assert_eq!(db.pending(), 0);
}

#[tokio::test]
async fn capabilities_token_takes_an_http_caller_and_an_expiry() {
    let (app, _, db, _) = sql_app(Dialect::Postgres);
    db.reply([Reply::Affected(1), Reply::Rows(vec![vec![int(8)]])]);
    let before = unix_now();
    app.command("capabilities:token 2 --name=ci --caller=http --expires=90d")
        .await
        .assert_successful();
    let after = unix_now();
    let insert = &db.sent()[0];
    assert!(insert.sql.contains("$6"), "{}", insert.sql);
    assert_eq!(insert.params[2], SqlValue::Text("http".into()));
    let ninety_days = 90 * 86_400;
    assert!(
        matches!(insert.params[4], SqlValue::Int(at)
            if (before + ninety_days..=after + ninety_days).contains(&at)),
        "{insert:?}"
    );
}

#[tokio::test]
async fn capabilities_token_two_issues_print_two_different_tokens() {
    let (app, _, db, _) = sql_app(Dialect::Sqlite);
    db.reply([
        Reply::Affected(1),
        Reply::Rows(vec![vec![int(1)]]),
        Reply::Affected(1),
        Reply::Rows(vec![vec![int(2)]]),
    ]);
    let first = app.command("capabilities:token 1 --name=a").await;
    let second = app.command("capabilities:token 1 --name=b").await;
    assert_ne!(first.output().trim(), second.output().trim());
}

#[tokio::test]
async fn capabilities_token_rejects_a_caller_other_than_cli_or_http() {
    let (app, _, db, _) = sql_app(Dialect::Sqlite);
    let mut callers = vec!["artisan", "web", "job", "agent"];
    if !cfg!(feature = "mcp") {
        callers.push("mcp");
    }
    let named = if cfg!(feature = "mcp") {
        "cli, http or mcp"
    } else {
        "cli or http"
    };
    for caller in callers {
        let result = app
            .command(&format!("capabilities:token 1 --name=x --caller={caller}"))
            .await;
        result
            .assert_failed()
            .assert_error_output_contains(named)
            .assert_output_missing(caller);
    }
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn capabilities_token_rejects_an_unknown_user_and_a_bad_expiry_without_writing() {
    let (app, _, db, _) = sql_app(Dialect::Sqlite);
    app.command("capabilities:token 9 --name=x")
        .await
        .assert_failed()
        .assert_error_output_contains("No user has the id \"9\"");
    app.command("capabilities:token 1 --name=x --expires=soon")
        .await
        .assert_failed()
        .assert_error_output_contains("90d");
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn capabilities_token_needs_a_user_and_a_name_unless_it_revokes() {
    let (app, _, db, _) = sql_app(Dialect::Sqlite);
    app.command("capabilities:token --name=x")
        .await
        .assert_exit_code(2);
    app.command("capabilities:token 1")
        .await
        .assert_exit_code(2);
    app.command("capabilities:token 1 --name=x --revoke 3")
        .await
        .assert_exit_code(2);
    assert!(db.sent().is_empty());
}

#[tokio::test]
async fn capabilities_token_revoke_deletes_the_row_by_id() {
    let (app, _, db, _) = sql_app(Dialect::MySql);
    db.reply([Reply::Affected(1), Reply::Affected(0)]);
    app.command("capabilities:token --revoke 5")
        .await
        .assert_successful()
        .assert_error_output_contains("5");
    app.command("capabilities:token --revoke 6")
        .await
        .assert_failed()
        .assert_error_output_contains("No token has the id 6.");
    let sent = db.sent();
    assert_eq!(sent[0].sql, "DELETE FROM capability_tokens WHERE id = ?");
    assert_eq!(sent[0].params, vec![SqlValue::Int(5)]);
    assert_eq!(sent[1].params, vec![SqlValue::Int(6)]);
}

#[tokio::test]
async fn capabilities_token_refuses_when_a_later_resolver_replaces_the_table() {
    let db = FakeDb::new(Dialect::Sqlite);
    let custom = laravel_capabilities::InMemoryTokenResolver::<User>::new();
    let token = custom.issue(user(1), "cli", None);
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(Arc::new(Probe::default())))
        .sql(
            db.clone() as Arc<dyn Db>,
            FakeUsers::with(&[1]) as Arc<dyn UserLoader<User>>,
        )
        .tokens(Arc::new(custom));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    for line in [
        "capabilities:token 1 --name=x",
        "capabilities:token --revoke 1",
    ] {
        app.command(line)
            .await
            .assert_failed()
            .assert_error_output_contains("CapabilitiesServiceProvider::tokens");
    }
    assert!(db.sent().is_empty());
    // The API serves the later resolver's tokens.
    let response = app.get("/api/capabilities/health").token(&token).await;
    assert_eq!(response.status(), 200, "{}", response.text());
}

#[tokio::test]
async fn capabilities_token_without_a_database_says_how_to_add_one() {
    let (app, _) = memory_app();
    for line in [
        "capabilities:token 1 --name=x",
        "capabilities:token --revoke 1",
    ] {
        app.command(line)
            .await
            .assert_failed()
            .assert_error_output_contains("CapabilitiesServiceProvider::sql");
    }
}

#[tokio::test]
async fn capabilities_list_prints_name_effective_surfaces_and_mutates() {
    let (app, _, _, _) = sql_app(Dialect::Sqlite);
    let result = app.command("capabilities:list").await;
    result.assert_successful();
    let output = result.output();
    let row = |name: &str| {
        output
            .lines()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("no row for {name} in:\n{output}"))
            .to_string()
    };
    for header in ["Name", "Surfaces", "Mutates"] {
        assert!(output.contains(header), "{output}");
    }
    let echo = row("ref-echo");
    assert!(echo.contains("http, cli") && echo.contains("no"), "{echo}");
    let create = row("ref-create");
    assert!(
        create.contains("http, cli") && create.contains("yes"),
        "{create}"
    );
    let ops = row("ops-count");
    assert!(ops.contains("artisan") && ops.contains("yes"), "{ops}");
}

/// Every surface, the default.
struct Everywhere;

impl Capability<User> for Everywhere {
    const NAME: &'static str = "everywhere";
    const DESCRIPTION: &'static str = "Read-only. Every surface.";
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

/// `capabilities:list` in an app with `everywhere` registered and its env replaced by `env`.
async fn everywhere_row(env: &[(&str, &str)]) -> String {
    let provider = CapabilitiesServiceProvider::<User>::new().add(Everywhere);
    let app = Application::configure()
        .replace_env(env.iter().copied().collect::<Env>())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let result = app.command("capabilities:list").await;
    result.assert_successful();
    result
        .output()
        .lines()
        .find(|line| line.contains("everywhere"))
        .expect("an everywhere row")
        .to_string()
}

#[tokio::test]
async fn capabilities_list_shows_web_among_the_default_surfaces() {
    let row = everywhere_row(&[]).await;
    assert!(row.contains("web, http, cli, artisan, job"), "{row}");
    let row = everywhere_row(&[("CAPABILITIES_SURFACES", "http,cli")]).await;
    assert!(row.contains("http, cli") && !row.contains("web"), "{row}");
}

#[tokio::test]
async fn capabilities_list_shows_surfaces_narrowed_by_the_global_flags() {
    let probe = Arc::new(Probe::default());
    let provider = CapabilitiesServiceProvider::<User>::new().add(RefCreate(probe));
    let app = Application::configure()
        .replace_env(
            [("CAPABILITIES_SURFACES", "http")]
                .into_iter()
                .collect::<Env>(),
        )
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let result = app.command("capabilities:list").await;
    result.assert_successful();
    let row = result
        .output()
        .lines()
        .find(|line| line.contains("ref-create"))
        .expect("a ref-create row")
        .to_string();
    assert!(row.contains("http") && !row.contains("cli"), "{row}");
}

#[tokio::test]
async fn capabilities_run_invokes_through_the_bus_as_artisan_and_prints_the_data() {
    let (app, probe, db, users) = sql_app(Dialect::Sqlite);
    let result = app
        .command(r#"capabilities:run ops-count --user=2 --input='{"name":"a"}'"#)
        .await;
    result.assert_successful();
    let data: serde_json::Value =
        serde_json::from_str(result.output().trim()).expect("the data is JSON on stdout");
    assert_eq!(data, json!({ "count": 1 }));
    assert_eq!(probe.runs("ops-count"), 1);
    assert_eq!(users.lookups(), vec!["2".to_string()]);
    assert!(db.sent().is_empty(), "no key, no idempotency row");
}

#[tokio::test]
async fn capabilities_run_goes_through_the_apps_bus_so_its_config_applies() {
    // The app turns artisan off: the command reaches the same bus as HTTP, which refuses it.
    let (app, probe, db, _) = sql_app_with(Dialect::Sqlite, &[("CAPABILITIES_SURFACES", "http")]);
    app.command(r#"capabilities:run ops-count --user=1 --input='{"name":"a"}'"#)
        .await
        .assert_exit_code(3)
        .assert_error_output_contains("forbidden: ")
        .assert_error_output_contains("artisan");
    assert_eq!(probe.runs("ops-count"), 0);
    // The bus the command used is the container's: it keeps idempotency rows on the app's Db.
    let bus = app.resolve::<CapabilityBus<User>>().await;
    db.reply([Reply::Affected(1), Reply::Affected(1)]);
    bus.invoke_value(
        "ref-create",
        user(1),
        Caller::Http,
        create_body(),
        Some("k-1"),
    )
    .await
    .expect("ref-create runs on http");
    let sent = db.sent();
    assert!(
        sent[0]
            .sql
            .starts_with("INSERT INTO capability_idempotency"),
        "{}",
        sent[0].sql
    );
    assert_eq!(sent[0].params[3], SqlValue::Text("k-1".into()));
}

#[tokio::test]
async fn capabilities_run_requires_input_and_takes_no_idempotency_key() {
    let (app, probe, _, _) = sql_app(Dialect::Sqlite);
    app.command("capabilities:run ops-count --user=1")
        .await
        .assert_failed()
        .assert_error_output_contains("--input");
    app.command(
        r#"capabilities:run ops-count --user=1 --input='{"name":"a"}' --idempotency-key=k-1"#,
    )
    .await
    .assert_failed()
    .assert_error_output_contains("--idempotency-key");
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn capabilities_run_exits_with_the_failure_cli_code() {
    let (app, probe, _, _) = sql_app(Dialect::Sqlite);
    // ref-create is not on the artisan surface: forbidden, exit 3.
    let result = app
        .command("capabilities:run ref-create --user=1 --input={}")
        .await;
    result
        .assert_exit_code(3)
        .assert_error_output_contains("forbidden: ")
        .assert_error_output_contains("artisan");
    assert_eq!(result.output(), "");
    // Bad input: validation_failed, exit 2, with the violation.
    app.command(r#"capabilities:run ops-count --user=1 --input='{"name":""}'"#)
        .await
        .assert_exit_code(2)
        .assert_error_output_contains("validation_failed: ")
        .assert_error_output_contains("name");
    // An unknown capability: not_found, exit 5.
    app.command("capabilities:run nope --user=1 --input={}")
        .await
        .assert_exit_code(5)
        .assert_error_output_contains("not_found: ");
    // authorize denies: forbidden, exit 3.
    probe.deny("ops-count");
    app.command(r#"capabilities:run ops-count --user=1 --input='{"name":"a"}'"#)
        .await
        .assert_exit_code(3);
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn capabilities_run_rejects_input_that_is_not_json_and_an_unknown_user() {
    let (app, probe, _, users) = sql_app(Dialect::Sqlite);
    app.command("capabilities:run ops-count --user=1 --input={bad")
        .await
        .assert_exit_code(2)
        .assert_error_output_contains("--input");
    app.command(r#"capabilities:run ops-count --user=9 --input='{"name":"a"}'"#)
        .await
        .assert_failed()
        .assert_error_output_contains("No user has the id \"9\"");
    users.fail();
    app.command(r#"capabilities:run ops-count --user=1 --input='{"name":"a"}'"#)
        .await
        .assert_failed()
        .assert_error_output_contains("the users table is gone");
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn capabilities_run_without_a_user_loader_says_how_to_add_one() {
    let (app, probe) = memory_app();
    app.command(r#"capabilities:run ops-count --user=1 --input='{"name":"a"}'"#)
        .await
        .assert_failed()
        .assert_error_output_contains("CapabilitiesServiceProvider::sql");
    assert_eq!(probe.total_runs(), 0);
}

#[tokio::test]
async fn capabilities_prune_deletes_expired_completed_rows_and_says_how_many() {
    let (app, _, db, _) = sql_app(Dialect::Sqlite);
    db.reply([Reply::Affected(3), Reply::Fail("the table is locked")]);
    app.command("capabilities:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("3");
    let sent = db.sent();
    assert_eq!(
        sent[0].sql,
        "DELETE FROM capability_idempotency WHERE id IN (SELECT id FROM capability_idempotency WHERE status = 'completed' AND expires_at <= ? LIMIT 1000) AND status = 'completed' AND expires_at <= ?"
    );
    app.command("capabilities:prune")
        .await
        .assert_failed()
        .assert_error_output_contains("the table is locked");
}

#[tokio::test]
async fn capabilities_prune_on_the_memory_store_prunes_it() {
    let (app, _) = memory_app();
    app.command("capabilities:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("0");
}

#[tokio::test]
async fn the_provider_schedules_the_prune_daily() {
    let (app, _, _, _) = sql_app(Dialect::Sqlite);
    let result = app.command("schedule:list --json").await;
    result.assert_successful();
    let tasks: serde_json::Value = serde_json::from_str(result.output()).expect("JSON tasks");
    let prune = tasks
        .as_array()
        .expect("a task list")
        .iter()
        .find(|task| {
            task["command"]
                .as_str()
                .is_some_and(|c| c.contains("capabilities:prune"))
        })
        .unwrap_or_else(|| panic!("no prune task in {tasks}"));
    assert_eq!(prune["expression"], "0 0 * * *", "{prune}");
}

#[tokio::test]
async fn a_handler_resolves_the_bus_from_the_container_and_invokes_with_its_own_caller() {
    let (app, probe, _, _) = sql_app(Dialect::Sqlite);
    let bus = app.resolve::<CapabilityBus<User>>().await;
    let invoked = bus
        .invoke_value("ref-create", user(1), Caller::Http, create_body(), None)
        .await
        .expect("ref-create runs on http");
    assert_eq!(invoked.data, json!({ "count": 1 }));
    assert_eq!(probe.runs("ref-create"), 1);
}

#[tokio::test]
async fn the_sql_provider_resolves_bearer_tokens_from_the_table() {
    let (app, probe, db, _) = sql_app(Dialect::Sqlite);
    let token = "a".repeat(64);
    db.reply([Reply::Rows(vec![vec![
        SqlValue::Text("1".into()),
        SqlValue::Text("cli".into()),
        SqlValue::Null,
    ]])]);
    let response = app
        .post("/api/capabilities/ref-create")
        .token(&token)
        .json(create_body())
        .await;
    assert_eq!(response.status(), 200, "{}", response.json());
    assert_eq!(
        db.sent()[0].params,
        vec![SqlValue::Text(hash_token(&token))]
    );
    assert_eq!(probe.runs("ref-create"), 1);
}

#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
#[tokio::test]
async fn the_provider_adds_the_token_and_idempotency_migrations_to_the_app() {
    let (app, _, _, _) = sql_app(Dialect::Sqlite);
    let listed = format!("{:?}", app.resolve::<laravel::db::Migrations>().await);
    assert!(
        listed.contains("create_capability_tokens_table"),
        "{listed}"
    );
    assert!(
        listed.contains("create_capability_idempotency_table"),
        "{listed}"
    );
}

// ---------------------------------------------------------------------------------------------
// The job surface: `CapabilityBus::dispatch` queues a `CapabilityJob`, and the job resolves the
// provider's `JobInvoker` from the container.
// ---------------------------------------------------------------------------------------------

/// An app with `everywhere` (read-only, so a run claims no row) and, when `sql` is set, the
/// provider's tables on a fake Db and users 1 and 2.
fn job_app(sql: bool) -> (Application, Arc<FakeUsers>) {
    let users = FakeUsers::with(&[1, 2]);
    let mut provider = CapabilitiesServiceProvider::<User>::new().add(Everywhere);
    if sql {
        provider = provider.sql(
            FakeDb::new(Dialect::Sqlite) as Arc<dyn Db>,
            users.clone() as Arc<dyn UserLoader<User>>,
        );
    }
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    (app, users)
}

fn everywhere_job(user_id: &str) -> CapabilityJob {
    CapabilityJob::new("everywhere", user_id, json!({ "name": "x" })).with_key("job-1")
}

#[tokio::test]
async fn dispatch_queues_a_capability_job_on_the_default_queue() {
    let (app, _) = job_app(true);
    app.scope(async || {
        let queue = laravel::queue::fake();
        let bus = app.resolve::<CapabilityBus<User>>().await;
        let key = bus
            .dispatch(
                "everywhere",
                &user(1),
                json!({ "name": "x" }),
                Some("job-1"),
            )
            .await
            .expect("dispatch queues the job");
        assert_eq!(key.as_deref(), Some("job-1"));

        let pushed = queue.pushed::<CapabilityJob>();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].queue(), "default");
        assert_eq!(pushed[0].job(), &everywhere_job("1"));
    })
    .await;
}

#[tokio::test]
async fn dispatch_without_sql_answers_not_configured_and_queues_nothing() {
    let (app, _) = job_app(false);
    app.scope(async || {
        let queue = laravel::queue::fake();
        let bus = app.resolve::<CapabilityBus<User>>().await;
        let failure = bus
            .dispatch("everywhere", &user(1), json!({ "name": "x" }), None)
            .await
            .expect_err("no queue without sql")
            .failure;
        assert_eq!(failure.code, ErrorCode::NotConfigured);
        queue.assert_nothing_pushed();
    })
    .await;
}

#[tokio::test]
async fn the_job_resolves_the_invoker_and_invokes_as_the_job_caller() {
    let (app, users) = job_app(true);
    app.job(everywhere_job("1")).await.assert_succeeded();
    assert_eq!(users.lookups(), ["1"]);
    let audit = Log::audits().pop().expect("an audit line");
    assert_eq!(audit.str_field("caller"), Some("job"), "{}", audit.text);
    assert_eq!(audit.str_field("result"), Some("success"), "{}", audit.text);
}

#[tokio::test]
async fn the_job_fails_without_retry_for_a_missing_user() {
    let (app, _) = job_app(true);
    let result = app.job(everywhere_job("9")).await;
    result.assert_failed();
    let outcome = format!("{result:?}");
    assert!(outcome.contains("retry: false"), "{outcome}");
    let error = result.error().expect("an error").to_string();
    assert!(error.contains('9'), "{error}");
}

#[tokio::test]
async fn the_job_retries_when_the_users_cannot_be_read() {
    let (app, users) = job_app(true);
    users.fail();
    let result = app.job(everywhere_job("1")).await;
    result.assert_failed();
    let outcome = format!("{result:?}");
    assert!(outcome.contains("retry: true"), "{outcome}");
}

#[tokio::test]
async fn the_job_without_sql_fails_without_retry_as_not_configured() {
    let (app, _) = job_app(false);
    let result = app.job(everywhere_job("1")).await;
    result.assert_failed();
    let outcome = format!("{result:?}");
    assert!(outcome.contains("retry: false"), "{outcome}");
    let error = result.error().expect("an error").to_string();
    assert!(error.contains("not_configured"), "{error}");
}

#[tokio::test]
async fn a_job_that_fails_for_good_is_logged_by_its_failed_hook() {
    // Install the recorder first: an event written before it is lost, and `tracing` caches its
    // callsite as disabled.
    Log::all();
    let (app, _) = job_app(true);
    app.scope(async || {
        let _ = everywhere_job("9").dispatch_sync().await;
    })
    .await;
    let failed = Log::errors()
        .into_iter()
        .find(|line| line.text.contains("capability job failed"))
        .expect("the failed hook logs the job");
    assert!(failed.text.contains("everywhere"), "{}", failed.text);
}

/// An in-memory queue driver, so a real `queue:work` can run jobs with no database: each
/// reservation counts as an attempt, and a release puts the job straight back but records the
/// delay it asked for.
#[derive(Clone, Default)]
struct MemoryQueue(Arc<std::sync::Mutex<MemoryState>>);

#[derive(Default)]
struct MemoryState {
    pending: std::collections::VecDeque<(String, u32)>,
    releases: Vec<std::time::Duration>,
    refuse: bool,
}

impl MemoryQueue {
    fn refusing() -> Self {
        let queue = Self::default();
        queue.0.lock().unwrap().refuse = true;
        queue
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().pending.len()
    }

    fn releases(&self) -> Vec<std::time::Duration> {
        self.0.lock().unwrap().releases.clone()
    }
}

struct MemoryJob {
    state: Arc<std::sync::Mutex<MemoryState>>,
    payload: String,
    attempts: u32,
}

impl laravel::queue::Driver for MemoryQueue {
    type Job = MemoryJob;

    async fn push(
        &self,
        _queue: &str,
        payload: String,
        _delay: std::time::Duration,
    ) -> laravel::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.refuse {
            return Err(laravel::Error::msg("the queue is full"));
        }
        state.pending.push_back((payload, 0));
        Ok(())
    }

    async fn reserve(&self, _queues: &[String]) -> laravel::Result<Option<MemoryJob>> {
        let next = self.0.lock().unwrap().pending.pop_front();
        Ok(next.map(|(payload, attempts)| MemoryJob {
            state: self.0.clone(),
            payload,
            attempts: attempts + 1,
        }))
    }

    async fn clear(&self, _queue: &str) -> laravel::Result<u64> {
        let mut state = self.0.lock().unwrap();
        let cleared = state.pending.len() as u64;
        state.pending.clear();
        Ok(cleared)
    }
}

impl laravel::queue::ReservedJob for MemoryJob {
    fn queue(&self) -> &str {
        "default"
    }

    fn payload(&self) -> &str {
        &self.payload
    }

    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> laravel::Result<laravel::queue::Reservation> {
        Ok(laravel::queue::Reservation::Held)
    }

    async fn delete(&self) -> laravel::Result<laravel::queue::Reservation> {
        Ok(laravel::queue::Reservation::Held)
    }

    async fn release(
        &self,
        delay: std::time::Duration,
    ) -> laravel::Result<laravel::queue::Reservation> {
        let mut state = self.state.lock().unwrap();
        state.releases.push(delay);
        state
            .pending
            .push_back((self.payload.clone(), self.attempts));
        Ok(laravel::queue::Reservation::Held)
    }
}

/// Registers [`MemoryQueue`] as the `memory` queue driver.
struct MemoryDriver(MemoryQueue);

impl laravel::foundation::ServiceProvider for MemoryDriver {
    fn register(&self, app: &mut laravel::container::Registrar) {
        let queue = self.0.clone();
        app.queue().extend("memory", move |_, _| {
            let queue = queue.clone();
            async move { Ok(queue) }
        });
    }
}

/// A job app whose default queue connection is `queue`.
fn memory_job_app(queue: MemoryQueue) -> (Application, Arc<FakeUsers>) {
    let users = FakeUsers::with(&[1, 2]);
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(Everywhere)
        .sql(
            FakeDb::new(Dialect::Sqlite) as Arc<dyn Db>,
            users.clone() as Arc<dyn UserLoader<User>>,
        );
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config.queue.add_connection(
                "memory",
                laravel::config::queue::ConnectionConfig::custom("memory"),
            );
            config.queue.default = "memory".to_string();
            config.queue.failed = laravel::config::queue::FailedJobs::Discard;
        })
        .with_providers(|providers| {
            providers.add(MemoryDriver(queue));
            providers.add(provider);
        })
        .create();
    (app, users)
}

#[tokio::test]
async fn a_worker_runs_a_retrying_job_three_times_then_fails_it_and_logs() {
    Log::all();
    let queue = MemoryQueue::default();
    let (app, users) = memory_job_app(queue.clone());
    users.fail();
    app.scope(async || {
        everywhere_job("1")
            .with_key("job-worker-tries")
            .dispatch()
            .await
            .expect("the memory queue takes the job");
    })
    .await;
    assert_eq!(queue.len(), 1);

    app.command("queue:work --stop-when-empty --sleep 0")
        .await
        .assert_successful();

    assert_eq!(
        users.lookups(),
        ["1", "1", "1"],
        "three attempts, then no more"
    );
    assert_eq!(
        queue.releases(),
        [
            std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(60)
        ],
        "each retry waits a growing backoff, so a short outage or a held key can clear"
    );
    assert_eq!(queue.len(), 0, "the failed job left the queue");
    let failed = Log::errors()
        .into_iter()
        .find(|line| {
            line.text.contains("capability job failed") && line.text.contains("job-worker-tries")
        })
        .expect("the failed hook logs the job after its last attempt");
    assert!(
        failed.text.contains("the users table is gone"),
        "{}",
        failed.text
    );
}

#[tokio::test]
async fn dispatch_answers_a_retryable_internal_when_the_app_queue_refuses_the_job() {
    let (app, _) = memory_job_app(MemoryQueue::refusing());
    app.scope(async || {
        let bus = app.resolve::<CapabilityBus<User>>().await;
        let error = bus
            .dispatch("everywhere", &user(1), json!({ "name": "x" }), None)
            .await
            .expect_err("the queue refuses the job");
        assert_eq!(error.failure.code, ErrorCode::Internal);
        assert!(error.failure.retryable);
        assert!(
            error.idempotency_key.is_none(),
            "a read-only call has no key"
        );
    })
    .await;
}
