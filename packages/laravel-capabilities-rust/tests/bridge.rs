//! The bridge between Laravel for Rust and `Api::handle`: the route list as data, request and
//! response conversion, and requests served through the provider's API.

mod common;

use std::sync::Arc;

use axum::body::Body;
use laravel::http::{Method, Request};
use laravel_capabilities::bridge::{self, BridgeRoute};
use laravel_capabilities::{
    ApiRequest, ApiResponse, CapabilitiesConfig, CapabilitiesServiceProvider,
    InMemoryTokenResolver, Mount, Surfaces,
};
use serde_json::{Value, json};

use common::{Probe, RefCreate, RefEcho, TestClock, User, create_body, user};

fn route(key: &'static str, method: Method, path: &str, requires_token: bool) -> BridgeRoute {
    BridgeRoute {
        key,
        method,
        path: path.to_string(),
        requires_token,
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
    let mut router = axum::Router::new();
    for path in ["/api/capabilities", "/api/capabilities/health"] {
        router = router.route(path, axum::routing::get(|| async {}));
    }
    for route in bridge::routes("capabilities", Surfaces::all()) {
        let path = format!("/api{}", route.path);
        let filter = if route.method == Method::GET {
            axum::routing::MethodFilter::GET
        } else {
            axum::routing::MethodFilter::POST
        };
        if route.key != "list" && route.key != "health" {
            router = router.route(&path, axum::routing::on(filter, || async {}));
        }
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
async fn a_body_that_is_not_json_is_no_body() {
    let request = loaded(
        "POST",
        "/api/capabilities/ref-echo",
        &[("content-type", "text/plain")],
        "not json",
    )
    .await;
    assert_eq!(
        bridge::to_api_request(&request, 2),
        ApiRequest::new("POST", "/capabilities/ref-echo").with_header("content-type", "text/plain")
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

impl App {
    async fn call(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let segments = uri
            .split('?')
            .next()
            .unwrap()
            .split('/')
            .filter(|part| !part.is_empty())
            .count()
            - 1;
        let bearer = token.map(|token| format!("Bearer {token}"));
        let mut headers = vec![("content-type", "application/json")];
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer.as_str()));
        }
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        let request = loaded(method, uri, &headers, &body).await;
        let (status, body, _) =
            read(bridge::serve(self.mount.api(), segments, request).await).await;
        (status, body)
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
