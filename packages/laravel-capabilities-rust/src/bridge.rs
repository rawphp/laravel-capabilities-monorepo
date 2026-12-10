//! The bridge between Laravel for Rust and [`Api::handle`]: the nine PHP routes as data, and the
//! conversions from a Laravel `Request` to an [`ApiRequest`] and from an [`ApiResponse`] back to
//! a Laravel `Response`.
//!
//! Every route is served by the same handler, which hands the request to [`Api::handle`]. The
//! API authenticates the bearer token itself, so a missing or bad token is the `unauthenticated`
//! envelope and never a framework 401.

use std::sync::Arc;

use laravel::http::{Json, Method, Request, Response};
use laravel::routing::Router;
use serde_json::Value;

use crate::api::{Api, ApiRequest, ApiResponse};
use crate::capability::Actor;
use crate::surface::Surfaces;

/// The prefix used when the configured one is empty.
const DEFAULT_PREFIX: &str = "capabilities";

/// One route the provider registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeRoute {
    /// The PHP `RouteTable` action key, such as `describe`.
    pub key: &'static str,
    /// The HTTP method.
    pub method: Method,
    /// The path under the app's `api` prefix, such as `/capabilities/{name}`.
    pub path: String,
    /// Whether the API answers `unauthenticated` without a valid bearer token.
    pub requires_token: bool,
}

/// The prefix with empty segments and surrounding slashes dropped; empty is `capabilities`.
pub fn normalize_prefix(prefix: &str) -> String {
    let segments: Vec<&str> = prefix.split('/').filter(|part| !part.is_empty()).collect();
    if segments.is_empty() {
        DEFAULT_PREFIX.to_string()
    } else {
        segments.join("/")
    }
}

/// The nine PHP routes, in PHP order, under `prefix`. None without the `http` or `cli` surface.
pub fn routes(prefix: &str, surfaces: Surfaces) -> Vec<BridgeRoute> {
    if !surfaces.contains(Surfaces::HTTP) && !surfaces.contains(Surfaces::CLI) {
        return Vec::new();
    }
    let prefix = format!("/{}", normalize_prefix(prefix));
    let table = [
        ("list", Method::GET, "", true),
        ("health", Method::GET, "/health", true),
        ("auth_token", Method::POST, "/auth/token", false),
        ("auth_device", Method::POST, "/auth/device", false),
        ("oauth_callback", Method::GET, "/auth/callback", false),
        (
            "approval_accept",
            Method::POST,
            "/approvals/{id}/accept",
            true,
        ),
        (
            "approval_reject",
            Method::POST,
            "/approvals/{id}/reject",
            true,
        ),
        ("describe", Method::GET, "/{name}", true),
        ("invoke", Method::POST, "/{name}", true),
    ];
    table
        .into_iter()
        .map(|(key, method, tail, requires_token)| BridgeRoute {
            key,
            method,
            path: format!("{prefix}{tail}"),
            requires_token,
        })
        .collect()
}

/// The request as the API sees it. The path keeps its last `segments` segments, which drops the
/// app's `api` prefix whatever it is, and its query. Every UTF-8 header is copied. A body that
/// was loaded and parses as JSON is the body; any other body is none, which the API reads as
/// `{}`.
pub fn to_api_request(request: &Request, segments: usize) -> ApiRequest {
    let parts: Vec<&str> = request
        .uri()
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let mut path = format!(
        "/{}",
        parts[parts.len().saturating_sub(segments)..].join("/")
    );
    if let Some(query) = request.uri().query() {
        path = format!("{path}?{query}");
    }
    let mut api_request = ApiRequest::new(request.method().as_str(), path);
    for (name, value) in request.headers() {
        if let Ok(value) = value.to_str() {
            api_request = api_request.with_header(name.as_str(), value);
        }
    }
    let body = request
        .content()
        .filter(|bytes| !bytes.is_empty())
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    match body {
        Some(body) => api_request.with_body(body),
        None => api_request,
    }
}

/// The API's envelope as a JSON response with the API's status.
pub fn from_api_response(response: ApiResponse) -> Response {
    Response::new(Json(response.body)).with_status(response.status)
}

/// Answer one Laravel request with the API.
pub async fn serve<U: Actor>(api: &Api<U>, segments: usize, request: Request) -> Response {
    from_api_response(api.handle(to_api_request(&request, segments)).await)
}

/// Register `routes` on `router`, each served by `api`.
pub fn register<U: Actor>(router: &mut Router, api: &Arc<Api<U>>, routes: &[BridgeRoute]) {
    for route in routes {
        let handler = Handler {
            api: api.clone(),
            segments: route
                .path
                .split('/')
                .filter(|part| !part.is_empty())
                .count(),
        };
        router.on(
            std::slice::from_ref(&route.method),
            &route.path,
            move |request: Request| handler.serve(request),
        );
    }
}

/// The handler of one route: the API and how many trailing path segments it reads.
struct Handler<U> {
    api: Arc<Api<U>>,
    segments: usize,
}

impl<U> Clone for Handler<U> {
    fn clone(&self) -> Self {
        Self {
            api: self.api.clone(),
            segments: self.segments,
        }
    }
}

impl<U: Actor> Handler<U> {
    async fn serve(self, request: Request) -> Response {
        serve(&self.api, self.segments, request).await
    }
}
