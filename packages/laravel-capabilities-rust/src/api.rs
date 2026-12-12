//! The v1 capability HTTP API as a framework-free handler: routing, bearer authentication and
//! the response envelopes. An app mounts [`Api::handle`] behind its own router.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::auth::{ResolvedToken, TokenResolver};
use crate::bus::{CapabilityBus, Invoked};
use crate::capability::{Actor, internal};
use crate::error::{ErrorCode, Failure, Violation};
use crate::surface::Caller;

/// The wire version `GET /capabilities/health` reports.
pub const API_VERSION: u32 = 1;

const DEFAULT_PREFIX: &str = "capabilities";

/// The browser and device login routes are not in v1; a token comes from the app.
const AUTH_STUB_MESSAGE: &str = "This login flow is not available. Create a personal access token in the app and run `capabilities auth login --token <token>`.";

/// One HTTP request, as the app's router hands it over.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<Value>,
    malformed_body: bool,
}

impl ApiRequest {
    /// `path` may carry a query string.
    pub fn new(method: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            headers: Vec::new(),
            body: None,
            malformed_body: false,
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Adds `Authorization: Bearer <token>`.
    pub fn with_bearer(self, token: &str) -> Self {
        self.with_header("Authorization", format!("Bearer {token}"))
    }

    /// The decoded JSON body. A request without one reads as `{}`.
    pub fn with_body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// A body that looks like JSON but does not parse. Invoke answers it `validation_failed`
    /// before it looks the capability up, as PHP does.
    pub(crate) fn with_malformed_body(mut self) -> Self {
        self.malformed_body = true;
        self
    }

    /// The first header with this name, matched case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// The status and JSON envelope to send back.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    pub status: u16,
    pub body: Value,
}

/// The capability API over a bus and a token resolver.
pub struct Api<U> {
    bus: CapabilityBus<U>,
    tokens: Arc<dyn TokenResolver<U>>,
    prefix: Vec<String>,
}

/// What the response meta names.
struct Meta<'a> {
    capability: Option<&'a str>,
    caller: Option<Caller>,
    request_id: Option<&'a str>,
}

enum Route<'a> {
    List,
    Health,
    Describe(&'a str),
    Invoke(&'a str),
}

impl<U: Actor> Api<U> {
    /// An API under `/capabilities`.
    pub fn new(bus: CapabilityBus<U>, tokens: Arc<dyn TokenResolver<U>>) -> Self {
        Self {
            bus,
            tokens,
            prefix: segments(DEFAULT_PREFIX),
        }
    }

    /// Move every route under `prefix`, such as `/api/caps`.
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = segments(prefix);
        self
    }

    /// Route, authenticate and answer one request.
    pub async fn handle(&self, request: ApiRequest) -> ApiResponse {
        match self.authorize(&request).await {
            Ok(resolved) => self.answer(&request, resolved).await,
            Err(response) => response,
        }
    }

    /// The bearer token's user and caller, or the answer to a request that does not reach a
    /// route: a path outside the prefix, an auth stub, or a missing or bad token (an `mcp` token
    /// included). Resolves the token once; [`answer`](Self::answer) then serves the request with
    /// what it returned.
    pub(crate) async fn authorize(
        &self,
        request: &ApiRequest,
    ) -> Result<ResolvedToken<U>, ApiResponse> {
        let meta = Meta {
            capability: None,
            caller: None,
            request_id: request.header("x-request-id"),
        };
        let Some((method, rest, _)) = self.split(request) else {
            return Err(failure(not_found("Not found."), &meta));
        };
        if is_auth_stub(&method, &rest) {
            return Err(failure(not_found(AUTH_STUB_MESSAGE), &meta));
        }
        match self.authenticate(request).await {
            Ok(Some(found)) if works_here(found.1) => Ok(found),
            Ok(_) => Err(failure(
                Failure::new(ErrorCode::Unauthenticated, "Authentication required."),
                &meta,
            )),
            Err(failed) => Err(failure(failed, &meta)),
        }
    }

    /// Answer a request [`authorize`](Self::authorize) let through, as `user` and `caller`.
    pub(crate) async fn answer(
        &self,
        request: &ApiRequest,
        (user, caller): ResolvedToken<U>,
    ) -> ApiResponse {
        let mut meta = Meta {
            capability: None,
            caller: Some(caller),
            request_id: request.header("x-request-id"),
        };
        let Some((method, rest, query)) = self.split(request) else {
            return failure(not_found("Not found."), &meta);
        };

        let route = match (method.as_str(), rest.as_slice()) {
            ("GET", []) => Route::List,
            ("GET", ["health"]) => Route::Health,
            ("GET", [name]) => Route::Describe(name),
            ("POST", [name]) => Route::Invoke(name),
            _ => return failure(not_found("Not found."), &meta),
        };

        match route {
            Route::Health => success(
                json!({ "status": "ok", "api_version": API_VERSION }),
                false,
                &meta,
            ),
            Route::List => {
                let with_schemas = wants_schemas(query);
                let rows: Vec<Value> = self
                    .bus
                    .registry()
                    .entries()
                    .filter(|entry| entry.effective_surfaces().allows(caller))
                    .map(|entry| entry.catalog_row(with_schemas))
                    .collect();
                success(json!({ "capabilities": rows }), false, &meta)
            }
            Route::Describe(name) => {
                meta.capability = Some(name);
                match self.bus.registry().get(name) {
                    Some(entry) if entry.effective_surfaces().allows(caller) => {
                        success(entry.catalog_row(true), false, &meta)
                    }
                    _ => failure(not_found(&format!("Unknown capability \"{name}\".")), &meta),
                }
            }
            Route::Invoke(name) => {
                meta.capability = Some(name);
                if request.malformed_body {
                    let malformed =
                        Failure::new(ErrorCode::ValidationFailed, "Malformed JSON body.")
                            .with_violations(vec![Violation::new("body", "invalid_json")]);
                    return failure(malformed, &meta);
                }
                let body = match &request.body {
                    None | Some(Value::Null) => json!({}),
                    Some(body) => body.clone(),
                };
                let key = request.header("idempotency-key");
                match self.bus.invoke_value(name, user, caller, body, key).await {
                    Ok(Invoked {
                        data,
                        idempotent_replay,
                    }) => success(data, idempotent_replay, &meta),
                    Err(failed) => failure(failed, &meta),
                }
            }
        }
    }

    /// The request's uppercased method, its path segments under the prefix, and its query; none
    /// for a path outside the prefix.
    fn split<'r>(&self, request: &'r ApiRequest) -> Option<(String, Vec<&'r str>, &'r str)> {
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let under_prefix = parts.len() >= self.prefix.len()
            && parts
                .iter()
                .zip(&self.prefix)
                .all(|(part, want)| part == want);
        under_prefix.then(|| {
            (
                request.method.to_ascii_uppercase(),
                parts[self.prefix.len()..].to_vec(),
                query,
            )
        })
    }

    /// `Ok(None)` for a missing, malformed or unknown credential.
    async fn authenticate(
        &self,
        request: &ApiRequest,
    ) -> Result<Option<ResolvedToken<U>>, Failure> {
        let Some(header) = request.header("authorization") else {
            return Ok(None);
        };
        let Some((scheme, token)) = header.trim().split_once(char::is_whitespace) else {
            return Ok(None);
        };
        let token = token.trim();
        if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
            return Ok(None);
        }
        self.tokens.resolve(token).await.map_err(internal)
    }
}

/// Whether a token whose row names `caller` works on this API. An `mcp` token works only at
/// the MCP server, so here it is answered as an unknown token.
fn works_here(caller: Caller) -> bool {
    #[cfg(feature = "mcp")]
    if caller == Caller::Mcp {
        return false;
    }
    let _ = caller;
    true
}

fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_auth_stub(method: &str, rest: &[&str]) -> bool {
    matches!(
        (method, rest),
        ("POST", ["auth", "token"]) | ("POST", ["auth", "device"]) | ("GET", ["auth", "callback"])
    )
}

/// `include_schemas` set to anything but empty or `0`, or `schemas` in the `include` list.
fn wants_schemas(query: &str) -> bool {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .any(|(name, value)| match name {
            "include_schemas" => !value.is_empty() && value != "0",
            "include" => value.split(',').any(|item| item == "schemas"),
            _ => false,
        })
}

fn not_found(message: &str) -> Failure {
    Failure::new(ErrorCode::NotFound, message)
}

fn meta_json(meta: &Meta<'_>, idempotent_replay: bool) -> Value {
    json!({
        "capability": meta.capability,
        "caller": meta.caller,
        "idempotent_replay": idempotent_replay,
        "request_id": meta.request_id,
    })
}

fn success(data: Value, idempotent_replay: bool, meta: &Meta<'_>) -> ApiResponse {
    ApiResponse {
        status: 200,
        body: json!({
            "ok": true,
            "data": data,
            "meta": meta_json(meta, idempotent_replay),
        }),
    }
}

fn failure(failure: Failure, meta: &Meta<'_>) -> ApiResponse {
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
            "meta": meta_json(meta, false),
        }),
    }
}
