//! The bridge between Laravel for Rust and `Api::handle`: the route list as data, request and
//! response conversion, and requests served through the provider's API.

mod common;

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};

use axum::body::Body;
use laravel::axum::extract::Request as RawRequest;
use laravel::http::{Method, Request};
use laravel_capabilities::bridge::{self, BridgeRoute, RequestBody};
use laravel_capabilities::{
    ApiRequest, ApiResponse, BoxFuture, CapabilitiesConfig, CapabilitiesServiceProvider, ErrorCode,
    InMemoryIdempotencyStore, InMemoryTokenResolver, Mount, ResolvedToken, StoreError, Surfaces,
    TokenResolver,
};
use serde_json::{Value, json};

use common::{Probe, RefCreate, RefEcho, TestClock, User, create_body, user};

fn route(key: &'static str, method: Method, path: &str, requires_token: bool) -> BridgeRoute {
    BridgeRoute {
        key,
        method,
        path: path.to_string(),
        requires_token,
        reads_body: key == "invoke",
    }
}

fn nine_routes(prefix: &str) -> Vec<BridgeRoute> {
    vec![
        route("list", Method::GET, prefix, true),
        route("health", Method::GET, &format!("{prefix}/health"), true),
        route(
            "auth_token",
            Method::POST,
            &format!("{prefix}/auth/token"),
            false,
        ),
        route(
            "auth_device",
            Method::POST,
            &format!("{prefix}/auth/device"),
            false,
        ),
        route(
            "oauth_callback",
            Method::GET,
            &format!("{prefix}/auth/callback"),
            false,
        ),
        route(
            "approval_accept",
            Method::POST,
            &format!("{prefix}/approvals/{{id}}/accept"),
            true,
        ),
        route(
            "approval_reject",
            Method::POST,
            &format!("{prefix}/approvals/{{id}}/reject"),
            true,
        ),
        route("describe", Method::GET, &format!("{prefix}/{{name}}"), true),
        route("invoke", Method::POST, &format!("{prefix}/{{name}}"), true),
    ]
}

#[test]
fn the_nine_php_routes_in_php_order_and_only_the_auth_stubs_skip_the_token() {
    assert_eq!(
        bridge::routes("capabilities", Surfaces::all()),
        nine_routes("/capabilities")
    );
}

#[test]
fn health_requires_a_token() {
    let routes = bridge::routes("capabilities", Surfaces::all());
    let health = routes.iter().find(|route| route.key == "health").unwrap();
    assert!(health.requires_token);
    let open: Vec<&str> = routes
        .iter()
        .filter(|route| !route.requires_token)
        .map(|route| route.key)
        .collect();
    assert_eq!(open, ["auth_token", "auth_device", "oauth_callback"]);
}

#[test]
fn the_prefix_is_trimmed_and_an_empty_prefix_is_capabilities() {
    assert_eq!(
        bridge::routes("/caps/", Surfaces::HTTP),
        nine_routes("/caps")
    );
    assert_eq!(
        bridge::routes("v1//caps", Surfaces::CLI),
        nine_routes("/v1/caps")
    );
    assert_eq!(
        bridge::routes("", Surfaces::HTTP),
        nine_routes("/capabilities")
    );
    assert_eq!(
        bridge::routes("/", Surfaces::HTTP),
        nine_routes("/capabilities")
    );
}

#[test]
fn without_http_or_cli_there_are_no_routes() {
    assert!(bridge::routes("capabilities", Surfaces::ARTISAN).is_empty());
    assert!(bridge::routes("capabilities", Surfaces::empty()).is_empty());
    assert_eq!(bridge::routes("capabilities", Surfaces::CLI).len(), 9);
}

#[test]
fn the_route_paths_live_together_in_one_router() {
    // The app compiles its routes into an Axum router, which panics on a conflicting pattern.
    let mut router = axum::Router::<()>::new();
    for route in bridge::routes("capabilities", Surfaces::all()) {
        let filter = if route.method == Method::GET {
            axum::routing::MethodFilter::GET
        } else {
            axum::routing::MethodFilter::POST
        };
        let path = format!("/api{}", route.path);
        router = router.route(&path, axum::routing::on(filter, || async {}));
    }
    let _ = router;
}

fn laravel_request(method: &str, uri: &str, headers: &[(&str, &str)], body: &str) -> Request {
    let mut builder = http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    Request::from_http(builder.body(Body::from(body.to_string())).unwrap())
}

async fn loaded(method: &str, uri: &str, headers: &[(&str, &str)], body: &str) -> Request {
    let mut request = laravel_request(method, uri, headers, body);
    request.load_input().await.expect("the body loads");
    request
}

#[tokio::test]
async fn a_request_keeps_method_path_query_headers_and_json_body() {
    let request = loaded(
        "POST",
        "/api/capabilities/ref-echo?include=schemas",
        &[
            ("content-type", "application/json"),
            ("authorization", "Bearer secret"),
            ("idempotency-key", "k-1"),
        ],
        r#"{"message":"hi"}"#,
    )
    .await;

    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("POST", "/capabilities/ref-echo?include=schemas")
            .with_header("content-type", "application/json")
            .with_header("authorization", "Bearer secret")
            .with_header("idempotency-key", "k-1")
            .with_body(json!({ "message": "hi" }))
    );
}

#[tokio::test]
async fn the_path_drops_whatever_api_prefix_the_app_chose() {
    let request = loaded("GET", "/v2/edge/caps/inner/ref-echo", &[], "").await;
    assert_eq!(
        bridge::to_api_request(&request, 3),
        ApiRequest::new("GET", "/caps/inner/ref-echo")
    );
}

#[tokio::test]
async fn an_empty_body_is_no_body() {
    let request = loaded("POST", "/api/capabilities/ref-echo", &[], "").await;
    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("POST", "/capabilities/ref-echo")
    );
}

#[tokio::test]
async fn a_json_body_without_a_json_content_type_is_still_parsed() {
    let request = loaded(
        "POST",
        "/api/capabilities/ref-echo",
        &[("content-type", "text/plain")],
        r#"{"message":"plain"}"#,
    )
    .await;
    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("POST", "/capabilities/ref-echo")
            .with_header("content-type", "text/plain")
            .with_body(json!({ "message": "plain" }))
    );
}

#[tokio::test]
async fn a_body_that_does_not_look_like_json_is_no_body() {
    let request = loaded(
        "POST",
        "/api/capabilities/ref-echo",
        &[("content-type", "text/plain")],
        "not json",
    )
    .await;
    assert_eq!(bridge::request_body(&request), RequestBody::None);
    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("POST", "/capabilities/ref-echo").with_header("content-type", "text/plain")
    );
}

#[tokio::test]
async fn a_body_that_looks_like_json_but_does_not_parse_is_malformed() {
    for (content_type, body) in [
        ("text/plain", "{bad"),
        ("text/plain", "  [1,"),
        ("application/x-www-form-urlencoded", "{\"a\":"),
        ("text/plain; profile=json", "nope"),
    ] {
        let request = loaded(
            "POST",
            "/api/capabilities/ref-echo",
            &[("content-type", content_type)],
            body,
        )
        .await;
        assert_eq!(
            bridge::request_body(&request),
            RequestBody::Malformed,
            "{content_type} {body}"
        );
        assert_eq!(
            bridge::to_api_request(&request, 2),
            ApiRequest::new("POST", "/capabilities/ref-echo")
                .with_header("content-type", content_type),
            "a malformed body reaches the API as no body"
        );
    }
}

#[tokio::test]
async fn a_scalar_json_body_is_no_body_and_a_list_is_a_body() {
    let scalar = loaded(
        "POST",
        "/api/capabilities/ref-echo",
        &[("content-type", "application/json")],
        "\"hi\"",
    )
    .await;
    assert_eq!(bridge::request_body(&scalar), RequestBody::None);

    let list = loaded(
        "POST",
        "/api/capabilities/ref-echo",
        &[("content-type", "application/json")],
        "[1]",
    )
    .await;
    assert_eq!(bridge::request_body(&list), RequestBody::Json(json!([1])));
}

#[tokio::test]
async fn a_head_request_reaches_the_api_as_get() {
    let request = loaded("HEAD", "/api/capabilities/ref-echo", &[], "").await;
    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("GET", "/capabilities/ref-echo")
    );
}

#[test]
fn a_request_whose_body_was_never_read_has_no_body() {
    let request = laravel_request("POST", "/api/capabilities/ref-echo", &[], r#"{"a":1}"#);
    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("POST", "/capabilities/ref-echo")
    );
}

#[test]
fn a_header_that_is_not_utf8_is_dropped() {
    let mut request = http::Request::builder()
        .method("GET")
        .uri("/api/capabilities")
        .body(Body::empty())
        .unwrap();
    request.headers_mut().insert(
        "x-binary",
        http::HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap(),
    );
    request
        .headers_mut()
        .insert("x-request-id", http::HeaderValue::from_static("req-1"));
    let request = Request::from_http(request);
    assert_eq!(
        bridge::to_api_request(&request, 1),
        ApiRequest::new("GET", "/capabilities").with_header("x-request-id", "req-1")
    );
}

async fn read(response: laravel::http::Response) -> (u16, Value, Option<String>) {
    let response = response.into_http();
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|value| value.to_str().unwrap().to_string());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap(),
        content_type,
    )
}

#[tokio::test]
async fn a_response_keeps_its_status_and_json_envelope() {
    let body = json!({ "ok": false, "error": { "code": "unauthenticated" } });
    let (status, read_body, content_type) = read(bridge::from_api_response(ApiResponse {
        status: 401,
        body: body.clone(),
    }))
    .await;
    assert_eq!(status, 401);
    assert_eq!(read_body, body);
    assert_eq!(content_type.as_deref(), Some("application/json"));
}

struct App {
    mount: Mount<User>,
    tokens: Arc<InMemoryTokenResolver<User>>,
    clock: TestClock,
    probe: Arc<Probe>,
}

fn app() -> App {
    let clock = TestClock::default();
    let probe = Arc::new(Probe::default());
    let tokens = Arc::new(InMemoryTokenResolver::with_clock(clock.source()));
    let mount = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .add(RefCreate(probe.clone()))
        .tokens(tokens.clone())
        .mount(&CapabilitiesConfig::default())
        .expect("the provider mounts");
    App {
        mount,
        tokens,
        clock,
        probe,
    }
}

/// Whether `path` (under the app's `/api` prefix) matches a route pattern such as `/caps/{name}`.
fn matches(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let path: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    pattern.len() == path.len()
        && pattern
            .iter()
            .zip(&path)
            .all(|(want, got)| want.starts_with('{') || want == got)
}

/// The first route that serves `method` and `uri`, as the app's router would pick it. HEAD is
/// served by the GET route.
fn route_for<'a>(routes: &'a [BridgeRoute], method: &str, uri: &str) -> &'a BridgeRoute {
    let method = if method == "HEAD" { "GET" } else { method };
    let path = uri.split('?').next().unwrap();
    let path = path.strip_prefix("/api").expect("an /api uri");
    routes
        .iter()
        .find(|route| route.method.as_str() == method && matches(&route.path, path))
        .unwrap_or_else(|| panic!("no route for {method} {uri}"))
}

fn raw_request(
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> RawRequest {
    let mut builder = http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(body.into()).unwrap()
}

/// Serve one request through the handler the router would run for it.
async fn serve(
    mount: &Mount<User>,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (u16, Value) {
    let route = route_for(mount.routes(), method, uri);
    let response = bridge::handler(mount.api(), route)
        .serve(raw_request(method, uri, headers, body))
        .await;
    let (status, body, _) = read(response).await;
    (status, body)
}

fn bearer(token: Option<&str>) -> Option<String> {
    token.map(|token| format!("Bearer {token}"))
}

impl App {
    async fn call(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let bearer = bearer(token);
        let mut headers = vec![("content-type", "application/json")];
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer.as_str()));
        }
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        serve(&self.mount, method, uri, &headers, body.into_bytes()).await
    }

    async fn raw(
        &self,
        uri: &str,
        content_type: &str,
        token: Option<&str>,
        body: &str,
    ) -> (u16, Value) {
        let bearer = bearer(token);
        let mut headers = vec![("content-type", content_type), ("x-request-id", "req-9")];
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer.as_str()));
        }
        serve(&self.mount, "POST", uri, &headers, body.as_bytes().to_vec()).await
    }
}

fn assert_unauthenticated((status, body): (u16, Value)) {
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "unauthenticated");
    assert_eq!(body["error"]["cli_exit"], 3);
}

#[tokio::test]
async fn the_auth_stubs_answer_not_found_with_the_token_login_hint_and_need_no_token() {
    let app = app();
    for (method, uri) in [
        ("POST", "/api/capabilities/auth/token"),
        ("POST", "/api/capabilities/auth/device"),
        ("GET", "/api/capabilities/auth/callback"),
    ] {
        let (status, body) = app.call(method, uri, None, None).await;
        assert_eq!(status, 404, "{method} {uri}: {body}");
        assert_eq!(body["error"]["code"], "not_found");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("capabilities auth login --token"),
            "{method} {uri}: {message}"
        );
    }
}

#[tokio::test]
async fn the_approval_routes_answer_not_found() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    for uri in [
        "/api/capabilities/approvals/a-1/accept",
        "/api/capabilities/approvals/a-1/reject",
    ] {
        let (status, body) = app.call("POST", uri, Some(&token), None).await;
        assert_eq!(status, 404, "{uri}: {body}");
        assert_eq!(body["error"]["code"], "not_found");
    }
}

#[tokio::test]
async fn a_missing_unknown_expired_or_unknown_caller_token_is_the_unauthenticated_envelope() {
    let app = app();
    let expired = app.tokens.issue(
        user(1),
        "cli",
        Some(app.clock.now() + std::time::Duration::from_secs(60)),
    );
    app.clock.advance(std::time::Duration::from_secs(120));
    let bot = app.tokens.issue(user(1), "bot", None);

    for token in [
        None,
        Some("not-a-token"),
        Some(expired.as_str()),
        Some(bot.as_str()),
    ] {
        assert_unauthenticated(app.call("GET", "/api/capabilities", token, None).await);
        assert_unauthenticated(
            app.call(
                "POST",
                "/api/capabilities/ref-echo",
                token,
                Some(json!({ "message": "hi" })),
            )
            .await,
        );
    }
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn health_requires_a_token_and_answers_with_one() {
    let app = app();
    assert_unauthenticated(
        app.call("GET", "/api/capabilities/health", None, None)
            .await,
    );

    let token = app.tokens.issue(user(1), "cli", None);
    let (status, body) = app
        .call("GET", "/api/capabilities/health", Some(&token), None)
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["status"], "ok");
    assert_eq!(body["data"]["api_version"], 1);
}

#[tokio::test]
async fn the_catalog_includes_schemas_for_include_schemas_and_include_schemas_list() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);

    let (_, plain) = app
        .call("GET", "/api/capabilities", Some(&token), None)
        .await;
    assert!(
        plain["data"]["capabilities"][0]
            .get("input_schema")
            .is_none()
    );

    for uri in [
        "/api/capabilities?include_schemas=1",
        "/api/capabilities?include=schemas",
    ] {
        let (status, body) = app.call("GET", uri, Some(&token), None).await;
        assert_eq!(status, 200, "{uri}: {body}");
        let rows = body["data"]["capabilities"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{uri}");
        for row in rows {
            assert!(row["input_schema"].is_object(), "{uri}: {row}");
            assert!(row["output_schema"].is_object(), "{uri}: {row}");
        }
    }
}

#[tokio::test]
async fn a_capability_is_invoked_through_the_bridge_and_runs_once() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);

    let (status, body) = app
        .call(
            "POST",
            "/api/capabilities/ref-create",
            Some(&token),
            Some(create_body()),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["meta"]["caller"], "cli");
    assert_eq!(app.probe.runs("ref-create"), 1);

    let (status, body) = app
        .call("GET", "/api/capabilities/ref-echo", Some(&token), None)
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["name"], "ref-echo");
}

#[test]
fn a_route_counts_its_path_segments() {
    let routes = bridge::routes("/ops/caps/", Surfaces::all());
    let segments: Vec<(&str, usize)> = routes
        .iter()
        .map(|route| (route.key, route.segments()))
        .collect();
    assert_eq!(
        segments,
        [
            ("list", 2),
            ("health", 3),
            ("auth_token", 4),
            ("auth_device", 4),
            ("oauth_callback", 4),
            ("approval_accept", 5),
            ("approval_reject", 5),
            ("describe", 3),
            ("invoke", 3),
        ]
    );
}

fn concrete(path: &str) -> String {
    format!(
        "/api{}",
        path.replace("{id}", "a-1").replace("{name}", "ref-echo")
    )
}

#[tokio::test]
async fn every_route_answers_unauthenticated_without_a_token_exactly_when_it_requires_one() {
    let app = app();
    let routes = app.mount.routes().to_vec();
    assert_eq!(routes.len(), 9);
    for route in &routes {
        let uri = concrete(&route.path);
        let response = bridge::handler(app.mount.api(), route)
            .serve(raw_request(route.method.as_str(), &uri, &[], Vec::new()))
            .await;
        let (status, body, _) = read(response).await;
        let unauthenticated = status == 401 && body["error"]["code"] == "unauthenticated";
        assert_eq!(
            unauthenticated, route.requires_token,
            "{} {uri}: {status} {body}",
            route.key
        );
    }
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_malformed_json_body_without_a_token_is_unauthenticated() {
    let app = app();
    assert_unauthenticated(
        app.raw(
            "/api/capabilities/ref-echo",
            "application/json",
            None,
            "{bad",
        )
        .await,
    );
    assert_unauthenticated(
        app.raw(
            "/api/capabilities/ref-echo",
            "application/json",
            Some("not-a-token"),
            "{bad",
        )
        .await,
    );
    assert_unauthenticated(
        app.raw(
            "/api/capabilities/ref-echo",
            "application/json; charset=utf-8",
            None,
            "{bad",
        )
        .await,
    );
    assert_eq!(app.probe.total_runs(), 0);
}

fn assert_malformed((status, body): (u16, Value), capability: &str) {
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["ok"], false);
    assert_eq!(
        body["error"],
        json!({
            "code": "validation_failed",
            "message": "Malformed JSON body.",
            "http_status": 422,
            "cli_exit": ErrorCode::ValidationFailed.cli_exit(),
            "retryable": false,
            "violations": [{ "field": "body", "message": "invalid_json" }],
        })
    );
    assert_eq!(
        body["meta"],
        json!({
            "capability": capability,
            "caller": "cli",
            "idempotent_replay": false,
            "request_id": "req-9",
        })
    );
}

#[tokio::test]
async fn a_malformed_json_body_is_validation_failed_and_never_runs() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    for (content_type, body) in [
        ("application/json", "{bad"),
        ("application/json", "{\"message\":"),
        ("text/plain", "{bad"),
        ("application/vnd.api+json", "nope"),
        ("application/json; charset=utf-8", "{bad"),
        ("Application/JSON ; charset=utf-8", "{bad"),
        ("application/vnd.api+json; ext=x", "nope"),
    ] {
        assert_malformed(
            app.raw(
                "/api/capabilities/ref-create",
                content_type,
                Some(&token),
                body,
            )
            .await,
            "ref-create",
        );
    }
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_malformed_body_is_answered_before_the_capability_is_looked_up() {
    // As in PHP's `CapabilityController::invoke`: an unknown name with a malformed body is 422,
    // not 404.
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    assert_malformed(
        app.raw(
            "/api/capabilities/no-such-cap",
            "application/json",
            Some(&token),
            "{bad",
        )
        .await,
        "no-such-cap",
    );
}

#[tokio::test]
async fn a_malformed_body_on_a_route_that_reads_no_body_is_ignored() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let (status, body) = serve(
        &app.mount,
        "GET",
        "/api/capabilities/ref-echo",
        &[
            ("content-type", "application/json"),
            ("authorization", bearer.as_str()),
        ],
        b"{bad".to_vec(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["name"], "ref-echo");
}

#[tokio::test]
async fn a_plain_text_body_is_no_body_and_the_capability_sees_an_empty_object() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let (status, body) = app
        .raw(
            "/api/capabilities/ref-create",
            "text/plain",
            Some(&token),
            "hello",
        )
        .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_ne!(body["error"]["message"], "Malformed JSON body.");
    assert_eq!(app.probe.total_runs(), 0);
}

/// A JSON body over the framework's default 2 MB body limit.
fn over_the_limit() -> Vec<u8> {
    let mut body = b"{\"message\":\"".to_vec();
    body.extend(std::iter::repeat_n(b'a', 3 * 1024 * 1024));
    body.extend(b"\"}");
    body
}

const BROKEN_MULTIPART: &[u8] = b"--XyZ\r\nno headers and no end";

#[tokio::test]
async fn a_body_over_the_limit_is_the_frameworks_413() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let body = over_the_limit();
    let route = route_for(app.mount.routes(), "POST", "/api/capabilities/ref-echo");
    let response = bridge::handler(app.mount.api(), route)
        .serve(raw_request(
            "POST",
            "/api/capabilities/ref-echo",
            &[
                ("content-type", "application/json"),
                ("authorization", bearer.as_str()),
            ],
            body,
        ))
        .await;
    assert_eq!(response.into_http().status().as_u16(), 413);
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_head_request_is_served_as_a_get() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let (status, body) = app
        .call("HEAD", "/api/capabilities/ref-echo", Some(&token), None)
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["name"], "ref-echo");
}

#[tokio::test]
async fn a_mount_with_its_own_prefix_serves_the_api_under_it() {
    let probe = Arc::new(Probe::default());
    let tokens = Arc::new(InMemoryTokenResolver::<User>::new());
    let mount = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .tokens(tokens.clone())
        .mount(&CapabilitiesConfig {
            prefix: "/ops/caps/".to_string(),
            ..CapabilitiesConfig::default()
        })
        .expect("mounts");
    let token = tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let with_token = [("authorization", bearer.as_str())];

    let (status, body) = serve(&mount, "GET", "/api/ops/caps/health", &[], Vec::new()).await;
    assert_unauthenticated((status, body));
    let (status, body) = serve(
        &mount,
        "GET",
        "/api/ops/caps/health",
        &with_token,
        Vec::new(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = serve(&mount, "GET", "/api/ops/caps", &with_token, Vec::new()).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["capabilities"][0]["name"], "ref-echo");
    let (status, body) = serve(&mount, "POST", "/api/ops/caps/auth/token", &[], Vec::new()).await;
    assert_eq!(status, 404, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("capabilities auth login --token"),
        "{body}"
    );
}

#[tokio::test]
async fn the_default_token_resolver_is_the_one_the_app_issues_on() {
    let provider =
        CapabilitiesServiceProvider::<User>::new().add(RefEcho(Arc::new(Probe::default())));
    let token = provider.in_memory_tokens().issue(user(1), "cli", None);
    let mount = provider
        .mount(&CapabilitiesConfig::default())
        .expect("mounts");
    let bearer = format!("Bearer {token}");
    let (status, body) = serve(
        &mount,
        "GET",
        "/api/capabilities/health",
        &[("authorization", bearer.as_str())],
        Vec::new(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
}

#[tokio::test]
async fn an_app_token_resolver_replaces_the_default_one() {
    let tokens = Arc::new(InMemoryTokenResolver::<User>::new());
    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(Arc::new(Probe::default())))
        .tokens(tokens.clone());
    let unused = provider.in_memory_tokens().issue(user(1), "cli", None);
    let mount = provider
        .mount(&CapabilitiesConfig::default())
        .expect("mounts");
    let bearer = format!("Bearer {unused}");
    assert_unauthenticated(
        serve(
            &mount,
            "GET",
            "/api/capabilities/health",
            &[("authorization", bearer.as_str())],
            Vec::new(),
        )
        .await,
    );
}

#[tokio::test]
async fn the_mount_keeps_idempotency_rows_in_the_apps_store() {
    let store = Arc::new(InMemoryIdempotencyStore::new());
    let probe = Arc::new(Probe::default());
    let tokens = Arc::new(InMemoryTokenResolver::<User>::new());
    let token = tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let headers = [
        ("content-type", "application/json"),
        ("authorization", bearer.as_str()),
        ("idempotency-key", "key-1"),
    ];
    let mut replays = Vec::new();
    for _ in 0..2 {
        let mount = CapabilitiesServiceProvider::<User>::new()
            .add(RefCreate(probe.clone()))
            .tokens(tokens.clone())
            .idempotency(store.clone())
            .mount(&CapabilitiesConfig::default())
            .expect("mounts");
        let (status, body) = serve(
            &mount,
            "POST",
            "/api/capabilities/ref-create",
            &headers,
            create_body().to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        replays.push(body["meta"]["idempotent_replay"].clone());
    }
    assert_eq!(replays, [json!(false), json!(true)]);
    assert_eq!(probe.runs("ref-create"), 1);
}

#[tokio::test]
async fn a_form_body_is_the_input_as_in_php() {
    let request = loaded(
        "POST",
        "/api/capabilities/ref-echo",
        &[("content-type", "application/x-www-form-urlencoded")],
        "message=from+form",
    )
    .await;
    assert_eq!(
        bridge::request_body(&request),
        RequestBody::Json(json!({ "message": "from form" }))
    );

    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let (status, body) = app
        .raw(
            "/api/capabilities/ref-echo",
            "application/x-www-form-urlencoded",
            Some(&token),
            "message=from+form",
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["message"], "from form");
    assert_eq!(app.probe.runs("ref-echo"), 1);
}

const MULTIPART: &str = "multipart/form-data; boundary=XyZ";

#[tokio::test]
async fn a_multipart_body_is_the_input_as_in_php() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let body = "--XyZ\r\nContent-Disposition: form-data; name=\"message\"\r\n\r\nfrom multipart\r\n--XyZ--\r\n";
    let (status, body) = app
        .raw("/api/capabilities/ref-echo", MULTIPART, Some(&token), body)
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["message"], "from multipart");
    assert_eq!(app.probe.runs("ref-echo"), 1);
}

#[tokio::test]
async fn a_broken_multipart_body_is_the_frameworks_400_not_malformed_json() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let route = route_for(app.mount.routes(), "POST", "/api/capabilities/ref-echo");
    let response = bridge::handler(app.mount.api(), route)
        .serve(raw_request(
            "POST",
            "/api/capabilities/ref-echo",
            &[
                ("content-type", MULTIPART),
                ("authorization", bearer.as_str()),
            ],
            BROKEN_MULTIPART.to_vec(),
        ))
        .await
        .into_http();
    assert_eq!(response.status().as_u16(), 400);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("Malformed JSON body."), "{text}");
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_malformed_body_under_a_custom_prefix_is_checked_for_its_token_then_validation_failed() {
    let probe = Arc::new(Probe::default());
    let tokens = Arc::new(InMemoryTokenResolver::<User>::new());
    let mount = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .tokens(tokens.clone())
        .mount(&CapabilitiesConfig {
            prefix: "/ops/caps/".to_string(),
            ..CapabilitiesConfig::default()
        })
        .expect("mounts");
    let uri = "/api/ops/caps/ref-echo";
    let json = ("content-type", "application/json");
    let request_id = ("x-request-id", "req-9");

    assert_unauthenticated(serve(&mount, "POST", uri, &[json, request_id], b"{bad".to_vec()).await);

    let bearer = format!("Bearer {}", tokens.issue(user(1), "cli", None));
    let with_token = [json, request_id, ("authorization", bearer.as_str())];
    assert_malformed(
        serve(&mount, "POST", uri, &with_token, b"{bad".to_vec()).await,
        "ref-echo",
    );
    assert_eq!(probe.total_runs(), 0);
}

fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn the_malformed_answer_has_the_shape_of_the_apis_own_validation_failed() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let (status, api_answer) = app
        .raw(
            "/api/capabilities/ref-create",
            "text/plain",
            Some(&token),
            "hello",
        )
        .await;
    assert_eq!(status, 422, "{api_answer}");
    let (status, malformed) = app
        .raw(
            "/api/capabilities/ref-create",
            "application/json",
            Some(&token),
            "{bad",
        )
        .await;
    assert_eq!(status, 422, "{malformed}");

    assert_eq!(keys(&malformed), keys(&api_answer));
    assert_eq!(keys(&malformed["error"]), keys(&api_answer["error"]));
    assert_eq!(keys(&malformed["meta"]), keys(&api_answer["meta"]));
    for key in ["code", "http_status", "cli_exit", "retryable"] {
        assert_eq!(malformed["error"][key], api_answer["error"][key], "{key}");
    }
    for key in ["capability", "caller", "idempotent_replay", "request_id"] {
        assert_eq!(malformed["meta"][key], api_answer["meta"][key], "{key}");
    }
    assert_eq!(
        keys(&malformed["error"]["violations"][0]),
        keys(&api_answer["error"]["violations"][0])
    );
}

#[tokio::test]
async fn a_body_the_framework_refuses_is_unauthenticated_without_a_token() {
    let app = app();
    let uri = "/api/capabilities/ref-echo";
    for token in [None, Some("Bearer not-a-token")] {
        for (content_type, body) in [
            ("application/json", over_the_limit()),
            (MULTIPART, BROKEN_MULTIPART.to_vec()),
        ] {
            let mut headers = vec![("content-type", content_type)];
            if let Some(token) = token {
                headers.push(("authorization", token));
            }
            assert_unauthenticated(serve(&app.mount, "POST", uri, &headers, body).await);
        }
    }
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_route_that_reads_no_body_never_loads_it() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let json = ("content-type", "application/json");
    let multipart = ("content-type", MULTIPART);

    for uri in ["/api/capabilities", "/api/capabilities/health"] {
        assert_unauthenticated(serve(&app.mount, "GET", uri, &[json], over_the_limit()).await);
        for (content_type, body) in [
            (json, over_the_limit()),
            (multipart, BROKEN_MULTIPART.to_vec()),
        ] {
            let headers = [content_type, ("authorization", bearer.as_str())];
            let (status, body) = serve(&app.mount, "GET", uri, &headers, body).await;
            assert_eq!(status, 200, "{uri}: {body}");
            assert_eq!(body["ok"], true, "{uri}");
        }
    }
    let (status, body) = serve(
        &app.mount,
        "POST",
        "/api/capabilities/auth/token",
        &[json],
        over_the_limit(),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(app.probe.total_runs(), 0);
}

/// A body that records whether anything read it, and is empty when read.
struct WatchedBody(Arc<AtomicBool>);

impl http_body::Body for WatchedBody {
    type Data = axum::body::Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        self.0.store(true, Ordering::SeqCst);
        Poll::Ready(None)
    }
}

/// Serve `method uri` with `headers` and a watched body; the answer and whether it was read.
async fn serve_watched(
    mount: &Mount<User>,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
) -> ((u16, Value), bool) {
    let polled = Arc::new(AtomicBool::new(false));
    let body = Body::new(WatchedBody(polled.clone()));
    let route = route_for(mount.routes(), method, uri);
    let response = bridge::handler(mount.api(), route)
        .serve(raw_request(method, uri, headers, body))
        .await;
    let (status, body, _) = read(response).await;
    ((status, body), polled.load(Ordering::SeqCst))
}

#[tokio::test]
async fn invoke_checks_the_token_before_it_reads_the_body() {
    let app = app();
    let uri = "/api/capabilities/ref-echo";
    for content_type in [
        MULTIPART,
        "application/json",
        "application/x-www-form-urlencoded",
    ] {
        for token in [None, Some("Bearer not-a-token")] {
            let mut headers = vec![("content-type", content_type)];
            if let Some(token) = token {
                headers.push(("authorization", token));
            }
            let (answer, read) = serve_watched(&app.mount, "POST", uri, &headers).await;
            assert_unauthenticated(answer);
            assert!(!read, "{content_type} {token:?}: the body was read");
        }
    }

    let token = app.tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let headers = [
        ("content-type", "application/json"),
        ("authorization", bearer.as_str()),
    ];
    let ((status, body), read) = serve_watched(&app.mount, "POST", uri, &headers).await;
    assert!(read, "with a good token the body is read");
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["error"]["code"], "validation_failed");
    assert_eq!(app.probe.total_runs(), 0);
}

#[tokio::test]
async fn a_route_other_than_invoke_never_reads_the_body() {
    let app = app();
    let token = app.tokens.issue(user(1), "cli", None);
    let bearer = format!("Bearer {token}");
    let headers = [
        ("content-type", "application/json"),
        ("authorization", bearer.as_str()),
    ];
    for (method, uri) in [
        ("GET", "/api/capabilities"),
        ("GET", "/api/capabilities/health"),
        ("GET", "/api/capabilities/ref-echo"),
        ("POST", "/api/capabilities/auth/token"),
        ("POST", "/api/capabilities/approvals/a-1/accept"),
    ] {
        let (_, read) = serve_watched(&app.mount, method, uri, &headers).await;
        assert!(!read, "{method} {uri}: the body was read");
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
async fn invoke_with_a_failing_token_store_is_internal_and_never_reads_the_body() {
    let probe = Arc::new(Probe::default());
    let mount = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .tokens(Arc::new(DownTokens))
        .mount(&CapabilitiesConfig::default())
        .expect("the provider mounts");
    let uri = "/api/capabilities/ref-echo";
    let headers = [
        ("content-type", "application/json"),
        ("authorization", "Bearer any"),
    ];
    let ((status, body), read) = serve_watched(&mount, "POST", uri, &headers).await;
    assert_eq!(status, 500, "{body}");
    assert_eq!(body["error"]["code"], "internal");
    assert!(!read, "the body was read before the caller was known");

    let (status, body) = serve(&mount, "POST", uri, &headers, b"{bad".to_vec()).await;
    assert_eq!(status, 500, "{body}");
    assert_eq!(body["error"]["code"], "internal");
    assert_eq!(probe.total_runs(), 0);
}

/// The in-memory resolver, counting how often it is asked.
struct CountingTokens {
    inner: InMemoryTokenResolver<User>,
    calls: AtomicUsize,
}

impl TokenResolver<User> for CountingTokens {
    fn resolve<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ResolvedToken<User>>, StoreError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.resolve(token)
    }
}

#[tokio::test]
async fn every_request_resolves_its_token_once() {
    let tokens = Arc::new(CountingTokens {
        inner: InMemoryTokenResolver::new(),
        calls: AtomicUsize::new(0),
    });
    let token = tokens.inner.issue(user(1), "cli", None);
    let probe = Arc::new(Probe::default());
    let mount = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe.clone()))
        .tokens(tokens.clone())
        .mount(&CapabilitiesConfig::default())
        .expect("the provider mounts");
    let good = format!("Bearer {token}");
    let body = serde_json::to_vec(&json!({ "ref": "a-1" })).unwrap();
    let malformed = b"{bad".to_vec();
    let cases: [(&str, &str, &str, &Vec<u8>, usize); 5] = [
        (
            "POST",
            "/api/capabilities/ref-echo",
            good.as_str(),
            &body,
            1,
        ),
        (
            "POST",
            "/api/capabilities/ref-echo",
            good.as_str(),
            &malformed,
            1,
        ),
        (
            "POST",
            "/api/capabilities/ref-echo",
            "Bearer not-a-token",
            &body,
            1,
        ),
        ("GET", "/api/capabilities/ref-echo", good.as_str(), &body, 1),
        ("GET", "/api/capabilities/health", good.as_str(), &body, 1),
    ];
    for (method, uri, bearer, sent, want) in cases {
        tokens.calls.store(0, Ordering::SeqCst);
        let headers = [
            ("content-type", "application/json"),
            ("authorization", bearer),
        ];
        serve(&mount, method, uri, &headers, sent.clone()).await;
        assert_eq!(
            tokens.calls.load(Ordering::SeqCst),
            want,
            "{method} {uri} {bearer} {}",
            String::from_utf8_lossy(sent)
        );
    }
}
