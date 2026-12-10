//! The bridge between Laravel for Rust and [`Api::handle`]: the nine PHP routes as data, and the
//! conversions from a Laravel `Request` to an [`ApiRequest`] and from an [`ApiResponse`] back to
//! a Laravel `Response`.
//!
//! Every route is served by a [`RouteHandler`], which hands the request to [`Api::handle`]. The
//! API authenticates the bearer token itself, so a missing or bad token is the `unauthenticated`
//! envelope and never a framework 401. Only the invoke route reads the body.

use std::sync::Arc;

use laravel::axum::body::Body;
use laravel::axum::extract::Request as RawRequest;
use laravel::axum::http::Request as HttpRequest;
use laravel::http::{IntoResponse, Json, Method, Request, Response, StatusCode, header};
use laravel::routing::Router;
use serde_json::{Map, Value, json};

use crate::api::{Api, ApiRequest, ApiResponse};
use crate::capability::Actor;
use crate::error::{ErrorCode, Failure, Violation};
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

impl BridgeRoute {
    /// How many segments the path has. The handler keeps that many from the end of the request
    /// path, which drops the app's `api` prefix whatever it is.
    pub fn segments(&self) -> usize {
        self.path.split('/').filter(|part| !part.is_empty()).count()
    }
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

/// What a request's body is to the API, read the way the PHP bridge reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum RequestBody {
    /// No body, an empty one, a JSON scalar, or a body with no form fields that does not look
    /// like JSON. The API reads it as `{}`.
    None,
    /// A JSON object or list, or the form or multipart fields as an object.
    Json(Value),
    /// A body that looks like JSON (a JSON content type, or text that starts with `{` or `[`)
    /// but does not parse. Invoke answers it `validation_failed`.
    Malformed,
}

/// The body of a request whose input was loaded, in PHP's order: a body that looks like JSON is
/// decoded; any other body is its form or multipart fields, without files, as PHP's
/// `$request->request->all()`. A body never read is [`RequestBody::None`].
pub fn request_body(request: &Request) -> RequestBody {
    let bytes = request.content().filter(|bytes| !bytes.is_empty());
    match bytes {
        Some(bytes) if looks_like_json(request, bytes) => {
            match serde_json::from_slice::<Value>(bytes) {
                Ok(value @ (Value::Object(_) | Value::Array(_))) => RequestBody::Json(value),
                Ok(_) => RequestBody::None,
                Err(_) => RequestBody::Malformed,
            }
        }
        _ => form_fields(request),
    }
}

/// The form or multipart fields of the request, without files; none when it has none.
fn form_fields(request: &Request) -> RequestBody {
    match request.parse::<Map<String, Value>>() {
        Ok(fields) if !fields.is_empty() => RequestBody::Json(Value::Object(fields)),
        _ => RequestBody::None,
    }
}

/// The request's content type, lowercased; empty without one.
fn content_type(request: &Request) -> String {
    request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// PHP's `looksLikeJson`: a content type that names JSON, or text that opens an object or list.
fn looks_like_json(request: &Request, bytes: &[u8]) -> bool {
    content_type(request).contains("json")
        || matches!(bytes.trim_ascii_start().first(), Some(b'{' | b'['))
}

/// Whether the framework reads the body as JSON: an `application/json` or `+json` media type.
/// Only such a body fails to load as JSON that does not parse; any other `400` is the
/// framework's own answer.
fn read_as_json(request: &Request) -> bool {
    let content_type = content_type(request);
    let media_type = content_type.split(';').next().unwrap_or_default().trim();
    media_type == "application/json" || media_type.ends_with("+json")
}

/// The request's path with only its last `segments` segments, which drops the app's `api`
/// prefix whatever it is.
fn api_path(request: &Request, segments: usize) -> String {
    let parts: Vec<&str> = request
        .uri()
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    format!(
        "/{}",
        parts[parts.len().saturating_sub(segments)..].join("/")
    )
}

/// `api_request` with every UTF-8 header of `request`.
fn with_headers(mut api_request: ApiRequest, request: &Request) -> ApiRequest {
    for (name, value) in request.headers() {
        if let Ok(value) = value.to_str() {
            api_request = api_request.with_header(name.as_str(), value);
        }
    }
    api_request
}

/// The request as the API sees it: the path keeps its last `segments` segments and its query,
/// and every UTF-8 header is copied. HEAD is GET, as the router serves it. A JSON object or list
/// or the form fields are the body; anything else is none, which the API reads as `{}`.
pub fn to_api_request(request: &Request, segments: usize) -> ApiRequest {
    let api_request = without_body(request, segments);
    match request_body(request) {
        RequestBody::Json(body) => api_request.with_body(body),
        RequestBody::None | RequestBody::Malformed => api_request,
    }
}

/// [`to_api_request`] without a body.
fn without_body(request: &Request, segments: usize) -> ApiRequest {
    let mut path = api_path(request, segments);
    if let Some(query) = request.uri().query() {
        path = format!("{path}?{query}");
    }
    let method = if request.method() == Method::HEAD {
        Method::GET
    } else {
        request.method().clone()
    };
    with_headers(ApiRequest::new(method.as_str(), path), request)
}

/// The API's envelope as a JSON response with the API's status.
pub fn from_api_response(response: ApiResponse) -> Response {
    Response::new(Json(response.body)).with_status(response.status)
}

/// The handler that serves `route` with `api`.
pub fn handler<U: Actor>(api: &Arc<Api<U>>, route: &BridgeRoute) -> RouteHandler<U> {
    RouteHandler {
        api: api.clone(),
        segments: route.segments(),
        invoke: route.key == "invoke",
    }
}

/// Register `routes` on `router`, each served by its [`handler`].
pub fn register<U: Actor>(router: &mut Router, api: &Arc<Api<U>>, routes: &[BridgeRoute]) {
    for route in routes {
        let handler = handler(api, route);
        router.on(
            std::slice::from_ref(&route.method),
            &route.path,
            move |request: RawRequest| handler.serve(request),
        );
    }
}

/// The handler of one route: the API, how many trailing path segments it reads, and whether it
/// is the invoke route, the one route that reads the body.
pub struct RouteHandler<U> {
    api: Arc<Api<U>>,
    segments: usize,
    invoke: bool,
}

impl<U> Clone for RouteHandler<U> {
    fn clone(&self) -> Self {
        Self {
            api: self.api.clone(),
            segments: self.segments,
            invoke: self.invoke,
        }
    }
}

impl<U: Actor> RouteHandler<U> {
    /// Answer with the API. Only the invoke route loads the body, under the app's limits; the
    /// other routes never read it. On invoke, a body the framework refuses (over a limit, or a
    /// form it cannot read) is `unauthenticated` without a good token, else the framework's
    /// error. A body that looks like JSON but does not parse is `validation_failed` once the token
    /// is known good, as in PHP.
    pub async fn serve(self, request: RawRequest) -> Response {
        let (parts, body) = request.into_parts();
        if !self.invoke {
            let unread = Request::from_http(HttpRequest::from_parts(parts, Body::empty()));
            return from_api_response(self.api.handle(without_body(&unread, self.segments)).await);
        }
        let mut loaded = Request::from_http(HttpRequest::from_parts(parts.clone(), body));
        let malformed = match loaded.load_input().await {
            Ok(()) => request_body(&loaded) == RequestBody::Malformed,
            Err(error) => {
                let unparsed_json =
                    error.status() == StatusCode::BAD_REQUEST && read_as_json(&loaded);
                loaded = Request::from_http(HttpRequest::from_parts(parts, Body::empty()));
                if !unparsed_json {
                    let probe = self.probe(&loaded).await;
                    if probe.status != 200 {
                        return from_api_response(probe);
                    }
                    return error.into_response();
                }
                true
            }
        };
        if malformed {
            return from_api_response(self.malformed(&loaded).await);
        }
        from_api_response(
            self.api
                .handle(to_api_request(&loaded, self.segments))
                .await,
        )
    }

    /// The API's answer to `GET {prefix}/health` with the request's headers: the token check's
    /// answer when the token is missing or bad, so the answer is the API's own.
    async fn probe(&self, request: &Request) -> ApiResponse {
        let path = api_path(request, self.segments);
        let (prefix, _) = path.rsplit_once('/').unwrap_or_default();
        self.api
            .handle(with_headers(
                ApiRequest::new("GET", format!("{prefix}/health")),
                request,
            ))
            .await
    }

    /// The answer to a malformed invoke body: the token check's answer when it fails, else
    /// `validation_failed` for the named capability.
    async fn malformed(&self, request: &Request) -> ApiResponse {
        let path = api_path(request, self.segments);
        let (_, name) = path.rsplit_once('/').unwrap_or_default();
        let probe = self.probe(request).await;
        if probe.status != 200 {
            return probe;
        }
        let failure = Failure::new(ErrorCode::ValidationFailed, "Malformed JSON body.")
            .with_violations(vec![Violation::new("body", "invalid_json")]);
        let mut meta = probe.body["meta"].clone();
        meta["capability"] = json!(name);
        meta["idempotent_replay"] = json!(false);
        ApiResponse {
            status: failure.http_status,
            body: json!({
                "ok": false,
                "error": {
                    "code": failure.code,
                    "message": failure.message,
                    "http_status": failure.http_status,
                    "cli_exit": failure.cli_exit(),
                    "retryable": failure.retryable,
                    "violations": failure.violations,
                },
                "meta": meta,
            }),
        }
    }
}
