//! The provider in a real Laravel for Rust app: registered with `with_providers`, booted by the
//! framework, and served by the app's own router.

mod common;

use std::sync::Arc;

use laravel::Application;
use laravel::config::Env;
use laravel::testing::MakesHttpRequests;
use laravel_capabilities::CapabilitiesServiceProvider;
use serde_json::json;

use common::{Probe, RefCreate, RefEcho, User, create_body, user};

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

#[tokio::test]
async fn an_app_with_an_unknown_surface_fails_to_boot() {
    let (app, _, _) = app(&[("CAPABILITIES_SURFACES", "http,sms")]);
    let error = app.boot().await.expect_err("boot fails");
    assert!(error.to_string().contains("sms"), "{error}");
}
