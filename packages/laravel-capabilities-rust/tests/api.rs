//! RS-007, RS-009, RS-012: `Api::handle` routing, authentication and envelopes beyond the
//! wire cases.

mod common;

use std::time::{Duration, SystemTime};

use std::sync::Arc;

use common::{
    CountOutput, Harness, NameInput, Probe, User, harness, harness_with, reference_builder, user,
};
use laravel_capabilities::prelude::*;
use laravel_capabilities::{
    API_VERSION, Api, ApiRequest, ApiResponse, BoxFuture, RegistryConfig, ResolvedToken,
    StoreError, TokenResolver,
};
use serde_json::{Value, json};

async fn get(h: &Harness, path: &str, token: &str) -> ApiResponse {
    h.api
        .handle(ApiRequest::new("GET", path).with_bearer(token))
        .await
}

async fn post(h: &Harness, path: &str, token: &str, body: Value) -> ApiResponse {
    h.api
        .handle(
            ApiRequest::new("POST", path)
                .with_bearer(token)
                .with_body(body),
        )
        .await
}

fn names(response: &ApiResponse) -> Vec<String> {
    response.body["data"]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_api_version_is_one() {
    assert_eq!(API_VERSION, 1);
}

#[tokio::test]
async fn a_success_envelope_has_exactly_ok_data_and_meta() {
    let h = harness();
    let token = h.token(1, "cli");
    let response = h
        .api
        .handle(
            ApiRequest::new("POST", "/capabilities/ref-echo")
                .with_bearer(&token)
                .with_header("X-Request-Id", "req-1")
                .with_body(json!({ "message": "hi" })),
        )
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body,
        json!({
            "ok": true,
            "data": { "message": "hi" },
            "meta": {
                "capability": "ref-echo",
                "caller": "cli",
                "idempotent_replay": false,
                "request_id": "req-1"
            }
        })
    );
}

#[tokio::test]
async fn an_error_envelope_has_every_field_and_a_null_request_id_by_default() {
    let h = harness();
    let token = h.token(1, "http");
    let response = post(
        &h,
        "/capabilities/ref-forbidden",
        &token,
        json!({ "message": "x" }),
    )
    .await;
    assert_eq!(response.status, 403);
    assert_eq!(
        response.body,
        json!({
            "ok": false,
            "error": {
                "code": "forbidden",
                "message": "This action is unauthorized.",
                "http_status": 403,
                "cli_exit": 3,
                "retryable": false,
                "violations": []
            },
            "meta": {
                "capability": "ref-forbidden",
                "caller": "http",
                "idempotent_replay": false,
                "request_id": null
            }
        })
    );
}

#[tokio::test]
async fn an_unauthenticated_envelope_names_no_capability_or_caller() {
    let h = harness();
    let response = h
        .api
        .handle(ApiRequest::new("POST", "/capabilities/ref-echo").with_header("x-request-id", "r9"))
        .await;
    assert_eq!(response.status, 401);
    assert_eq!(
        response.body["error"]["message"],
        "Authentication required."
    );
    assert_eq!(
        response.body["meta"],
        json!({ "capability": null, "caller": null, "idempotent_replay": false, "request_id": "r9" })
    );
}

#[tokio::test]
async fn every_bad_credential_is_unauthenticated() {
    let h = harness();
    let expired = h.tokens.issue(user(1), "cli", Some(SystemTime::UNIX_EPOCH));
    let revoked = h.token(1, "cli");
    h.tokens.revoke(&revoked);
    let artisan = h.token(1, "artisan");
    let admin = h.token(1, "admin");
    // A token row cannot name `web`: only server code passes `Caller::Web`.
    let web = h.token(1, "web");
    let valid = h.token(1, "cli");

    let requests = [
        ApiRequest::new("GET", "/capabilities"),
        ApiRequest::new("GET", "/capabilities")
            .with_header("Authorization", format!("Basic {valid}")),
        ApiRequest::new("GET", "/capabilities").with_header("Authorization", "Bearer "),
        ApiRequest::new("GET", "/capabilities").with_header("Authorization", "Bearer"),
        ApiRequest::new("GET", "/capabilities").with_bearer("nope"),
        ApiRequest::new("GET", "/capabilities").with_bearer(&expired),
        ApiRequest::new("GET", "/capabilities").with_bearer(&revoked),
        ApiRequest::new("GET", "/capabilities").with_bearer(&artisan),
        ApiRequest::new("GET", "/capabilities").with_bearer(&admin),
        ApiRequest::new("GET", "/capabilities").with_bearer(&web),
        ApiRequest::new("GET", "/capabilities/nope"),
        ApiRequest::new("PUT", "/capabilities/ref-echo"),
    ];
    for request in requests {
        let response = h.api.handle(request).await;
        assert_eq!(response.status, 401, "{}", response.body);
        assert_eq!(response.body["error"]["code"], "unauthenticated");
        assert_eq!(response.body["error"]["cli_exit"], 3);
    }
    assert_eq!(h.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_token_expires_on_the_clock() {
    let h = harness();
    let token = h.tokens.issue(
        user(1),
        "cli",
        Some(h.clock.now() + Duration::from_secs(60)),
    );
    assert_eq!(get(&h, "/capabilities/health", &token).await.status, 200);
    h.clock.advance(Duration::from_secs(60));
    assert_eq!(get(&h, "/capabilities/health", &token).await.status, 401);
}

#[tokio::test]
async fn the_header_name_and_bearer_scheme_are_case_insensitive() {
    let h = harness();
    let token = h.token(1, "cli");
    for header in [
        format!("bearer {token}"),
        format!("BEARER {token}"),
        format!("Bearer   {token}  "),
    ] {
        let response = h
            .api
            .handle(
                ApiRequest::new("GET", "/capabilities/health")
                    .with_header("authorization", &header),
            )
            .await;
        assert_eq!(response.status, 200, "{header}");
    }
}

#[tokio::test]
async fn health_reports_ok_and_the_api_version() {
    let h = harness();
    let token = h.token(1, "cli");
    let response = get(&h, "/capabilities/health", &token).await;
    assert_eq!(
        response.body["data"],
        json!({ "status": "ok", "api_version": 1 })
    );
    assert_eq!(response.body["meta"]["caller"], "cli");
    assert_eq!(response.body["meta"]["capability"], Value::Null);
}

#[tokio::test]
async fn list_rows_carry_the_catalog_fields_and_effective_surfaces() {
    let h = harness();
    let token = h.token(1, "http");
    let response = get(&h, "/capabilities", &token).await;
    assert_eq!(response.status, 200);
    assert_eq!(
        names(&response),
        [
            "ref-echo",
            "ref-create",
            "ref-http-only",
            "ref-forbidden",
            "ref-domain-error",
            "ref-bad-output"
        ]
    );
    let rows = response.body["data"]["capabilities"].as_array().unwrap();
    assert_eq!(
        rows[0],
        json!({
            "name": "ref-echo",
            "description": "Read-only. Returns its input.",
            "surfaces": ["http", "cli"],
            "readOnly": true,
            "idempotent": true
        })
    );
    assert_eq!(rows[2]["surfaces"], json!(["http"]));
    assert_eq!(rows[2]["readOnly"], false);
    assert_eq!(rows[2]["idempotent"], false);
    assert_eq!(response.body["meta"]["caller"], "http");
}

/// A capability on the default surfaces, every one the crate compiles.
struct Everywhere;

impl Capability<User> for Everywhere {
    const NAME: &'static str = "everywhere";
    const DESCRIPTION: &'static str = "Every surface.";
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

#[tokio::test]
async fn on_the_default_config_list_and_describe_show_web_first_among_the_effective_surfaces() {
    let probe = Arc::new(Probe::default());
    let h = harness_with(
        reference_builder(&probe).add(Everywhere),
        &RegistryConfig::default(),
        probe,
    );
    let token = h.token(1, "http");

    let list = get(&h, "/capabilities", &token).await;
    assert_eq!(list.status, 200);
    let rows = list.body["data"]["capabilities"].as_array().unwrap();
    let row = |name: &str| {
        rows.iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .clone()
    };
    let mut every = vec!["web", "http", "cli", "artisan", "job"];
    if cfg!(feature = "mcp") {
        every.push("mcp");
    }
    if cfg!(feature = "agent") {
        every.push("agent");
    }
    let every = json!(every);
    assert_eq!(
        row("everywhere")["surfaces"],
        every,
        "a capability on every surface lists web, which no token can use"
    );
    assert_eq!(row("ref-echo")["surfaces"], json!(["http", "cli"]));
    assert_eq!(row("ref-http-only")["surfaces"], json!(["http"]));

    let describe = get(&h, "/capabilities/everywhere", &token).await;
    assert_eq!(describe.status, 200);
    assert_eq!(describe.body["data"]["surfaces"], every);
}

#[tokio::test]
async fn list_hides_what_the_caller_cannot_reach() {
    let h = harness();
    let token = h.token(1, "cli");
    let response = get(&h, "/capabilities/", &token).await;
    assert!(!names(&response).contains(&"ref-http-only".to_string()));
    assert_eq!(names(&response).len(), 5);
}

#[tokio::test]
async fn schemas_are_listed_only_when_asked_for() {
    let h = harness();
    let token = h.token(1, "cli");
    for (query, included) in [
        ("", false),
        ("?include_schemas=1", true),
        ("?include_schemas=true", true),
        ("?include_schemas=0", false),
        ("?include_schemas=", false),
        ("?include=schemas", true),
        ("?include=meta,schemas", true),
        ("?include=meta", false),
        ("?other=1&include_schemas=yes", true),
    ] {
        let response = get(&h, &format!("/capabilities{query}"), &token).await;
        let row = &response.body["data"]["capabilities"][0];
        assert_eq!(row.get("input_schema").is_some(), included, "{query}");
        assert_eq!(row.get("output_schema").is_some(), included, "{query}");
    }
}

#[tokio::test]
async fn describe_adds_both_schemas_and_hides_unreachable_capabilities() {
    let h = harness();
    let token = h.token(1, "cli");
    let response = get(&h, "/capabilities/ref-create?x=1", &token).await;
    assert_eq!(response.status, 200);
    let data = &response.body["data"];
    assert_eq!(data["name"], "ref-create");
    assert_eq!(data["readOnly"], false);
    assert_eq!(
        data["input_schema"]["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert!(data["output_schema"]["properties"]["count"].is_object());
    assert_eq!(response.body["meta"]["capability"], "ref-create");

    let hidden = get(&h, "/capabilities/ref-http-only", &token).await;
    assert_eq!(hidden.status, 404);
    assert_eq!(
        hidden.body["error"]["message"],
        "Unknown capability \"ref-http-only\"."
    );
}

#[tokio::test]
async fn unknown_routes_are_not_found() {
    let h = harness();
    let token = h.token(1, "cli");
    for (method, path) in [
        ("PUT", "/capabilities/ref-echo"),
        ("DELETE", "/capabilities"),
        ("POST", "/capabilities"),
        ("GET", "/capabilities/ref-echo/extra"),
        ("GET", "/other"),
        ("GET", "/capabilitiesx"),
        ("POST", "/capabilities/health/x"),
    ] {
        let response = h
            .api
            .handle(ApiRequest::new(method, path).with_bearer(&token))
            .await;
        assert_eq!(response.status, 404, "{method} {path}: {}", response.body);
        assert_eq!(response.body["error"]["code"], "not_found");
    }
    assert_eq!(h.probe.total_runs(), 0);
}

#[tokio::test]
async fn the_auth_routes_need_no_token_and_point_at_pat_login() {
    let h = harness();
    for (method, path) in [
        ("POST", "/capabilities/auth/token"),
        ("POST", "/capabilities/auth/device"),
        ("GET", "/capabilities/auth/callback?code=x"),
    ] {
        let response = h.api.handle(ApiRequest::new(method, path)).await;
        assert_eq!(response.status, 404, "{method} {path}");
        assert_eq!(response.body["error"]["code"], "not_found");
        assert!(
            response.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("capabilities auth login --token"),
            "{}",
            response.body
        );
    }
    let wrong_method = h
        .api
        .handle(ApiRequest::new("GET", "/capabilities/auth/token"))
        .await;
    assert_eq!(wrong_method.status, 401);
}

#[tokio::test]
async fn invoke_of_an_unreachable_capability_is_forbidden() {
    let h = harness();
    let token = h.token(1, "cli");
    let response = post(
        &h,
        "/capabilities/ref-http-only",
        &token,
        json!({ "name": "x" }),
    )
    .await;
    assert_eq!(response.status, 403);
    assert_eq!(response.body["meta"]["capability"], "ref-http-only");
}

#[tokio::test]
async fn a_claimed_caller_header_is_ignored() {
    let h = harness();
    let token = h.token(1, "cli");
    let request = ApiRequest::new("POST", "/capabilities/ref-http-only")
        .with_bearer(&token)
        .with_header("X-Capabilities-Caller", "http")
        .with_body(json!({ "name": "x" }));
    let response = h.api.handle(request).await;
    assert_eq!(response.status, 403);
    assert_eq!(response.body["meta"]["caller"], "cli");
}

#[tokio::test]
async fn the_idempotency_header_wins_over_the_body_key() {
    let h = harness();
    let token = h.token(1, "cli");
    let mut body = common::create_body();
    body["idempotency_key"] = json!("body-key");
    let send = |key: Option<&str>| {
        let mut request = ApiRequest::new("POST", "/capabilities/ref-create")
            .with_bearer(&token)
            .with_body(body.clone());
        if let Some(key) = key {
            request = request.with_header("idempotency-key", key);
        }
        request
    };
    assert_eq!(
        h.api.handle(send(Some("header-key"))).await.body["meta"]["idempotent_replay"],
        false
    );
    assert_eq!(
        h.api.handle(send(None)).await.body["meta"]["idempotent_replay"],
        false
    );
    assert_eq!(
        h.api.handle(send(Some("header-key"))).await.body["meta"]["idempotent_replay"],
        true
    );
    assert_eq!(
        h.api.handle(send(None)).await.body["meta"]["idempotent_replay"],
        true
    );
    assert_eq!(h.store.len(), 2);

    let bad = h.api.handle(send(Some("bad key"))).await;
    assert_eq!(bad.status, 422);
    assert_eq!(
        bad.body["error"]["violations"][0]["field"],
        "idempotency_key"
    );
}

#[tokio::test]
async fn a_missing_body_is_an_empty_object_and_an_array_body_fails_at_root() {
    let h = harness();
    let token = h.token(1, "cli");
    let missing = h
        .api
        .handle(ApiRequest::new("POST", "/capabilities/ref-echo").with_bearer(&token))
        .await;
    assert_eq!(missing.status, 422);
    assert_eq!(missing.body["error"]["violations"][0]["field"], "message");

    let array = post(&h, "/capabilities/ref-echo", &token, json!([1])).await;
    assert_eq!(array.status, 422);
    assert_eq!(array.body["error"]["violations"][0]["field"], "(root)");
}

#[tokio::test]
async fn a_custom_prefix_moves_every_route() {
    let h = harness();
    let api: Api<common::User> =
        Api::new(h.bus.clone(), h.tokens.clone()).with_prefix("/api/caps/");
    let token = h.token(1, "cli");
    let listed = api
        .handle(ApiRequest::new("GET", "/api/caps").with_bearer(&token))
        .await;
    assert_eq!(listed.status, 200);
    let invoked = api
        .handle(
            ApiRequest::new("POST", "api/caps/ref-echo")
                .with_bearer(&token)
                .with_body(json!({ "message": "x" })),
        )
        .await;
    assert_eq!(invoked.status, 200);
    let old = api
        .handle(ApiRequest::new("GET", "/capabilities").with_bearer(&token))
        .await;
    assert_eq!(old.status, 404);
}

#[test]
fn a_request_reads_its_headers_case_insensitively() {
    let request = ApiRequest::new("get", "/x")
        .with_header("X-Request-Id", "a")
        .with_bearer("t");
    assert_eq!(request.header("x-request-id"), Some("a"));
    assert_eq!(request.header("AUTHORIZATION"), Some("Bearer t"));
    assert_eq!(request.header("missing"), None);
}

#[tokio::test]
async fn a_lowercase_method_routes() {
    let h = harness();
    let token = h.token(1, "cli");
    let response = h
        .api
        .handle(ApiRequest::new("get", "/capabilities/health").with_bearer(&token))
        .await;
    assert_eq!(response.status, 200);
}

/// A token store whose database is down.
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
async fn a_failing_token_store_is_internal_not_unauthenticated() {
    let h = harness();
    let api = Api::new(h.bus.clone(), Arc::new(DownTokens));
    let response = api
        .handle(
            ApiRequest::new("POST", "/capabilities/ref-create")
                .with_bearer("any")
                .with_body(common::create_body()),
        )
        .await;
    assert_eq!(response.status, 500);
    let error = &response.body["error"];
    assert_eq!(error["code"], "internal");
    assert_eq!(error["retryable"], true);
    assert_eq!(error["cli_exit"], 1);
    assert!(
        !error["message"].as_str().unwrap().contains("db"),
        "store details stay in the log"
    );
    assert_eq!(response.body["meta"]["caller"], Value::Null);
    assert_eq!(h.probe.total_runs(), 0);
}

/// A token store whose every token resolves to user 1 as one fixed caller.
struct FixedCaller(Caller);

impl TokenResolver<User> for FixedCaller {
    fn resolve<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<ResolvedToken<User>>, StoreError>> {
        Box::pin(async move { Ok(Some((user(1), self.0))) })
    }
}

#[tokio::test]
async fn only_a_cli_or_http_caller_works_on_the_http_api() {
    let h = harness();
    for (caller, status) in [
        (Caller::Cli, 200),
        (Caller::Http, 200),
        (Caller::Web, 401),
        (Caller::Artisan, 401),
    ] {
        let api = Api::new(h.bus.clone(), Arc::new(FixedCaller(caller)));
        let response = api
            .handle(ApiRequest::new("GET", "/capabilities/health").with_bearer("any"))
            .await;
        assert_eq!(response.status, status, "{caller}");
        if status == 401 {
            assert_eq!(response.body["error"]["code"], "unauthenticated");
        }
    }
    assert_eq!(h.probe.total_runs(), 0);
}
