//! The MCP server: one JSON-RPC 2.0 endpoint at `POST /api/{prefix}/mcp` that lists the
//! capabilities the `mcp` surface allows as tools and calls them through the bus.
//!
//! It speaks the Streamable HTTP transport without sessions or SSE: each POST carries one
//! message and gets one JSON answer, and GET and DELETE are `405`. Only a token whose caller is
//! `mcp` authenticates, and the token is checked before the body is read. A failed capability is
//! a tool result with `isError`, not a JSON-RPC error.

use std::sync::Arc;

use laravel::axum::extract::Request as RawRequest;
use laravel::axum::http::Request as HttpRequest;
use laravel::http::{IntoResponse, Json, Method, Request, Response, StatusCode, header};
use laravel::routing::Router;
use serde_json::{Map, Value, json};

use crate::auth::{TokenResolver, bearer};
use crate::bridge;
use crate::bus::CapabilityBus;
use crate::capability::{Actor, internal};
use crate::error::{ErrorCode, Failure, Violation};
use crate::registry::{CapabilityEntry, Registry};
use crate::surface::{Caller, Surfaces};

/// The protocol versions the server speaks, oldest first. The last is the default.
const PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2025-06-18"];

/// The key pattern the bus accepts, as a tool's `idempotency_key` property advertises it.
const KEY_PATTERN: &str = "^[A-Za-z0-9._:-]{1,128}$";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// The MCP endpoint: the bus it calls, the resolver that checks its tokens, and its path.
pub(crate) struct McpServer<U> {
    bus: CapabilityBus<U>,
    tokens: Arc<dyn TokenResolver<U>>,
    path: String,
}

impl<U> Clone for McpServer<U> {
    fn clone(&self) -> Self {
        Self {
            bus: self.bus.clone(),
            tokens: self.tokens.clone(),
            path: self.path.clone(),
        }
    }
}

/// The input schema of a capability the `mcp` surface allows, or `None` when it is no tool. MCP
/// requires an `inputSchema` of type `object`, so a capability whose input is not an object is
/// no tool.
fn tool_schema<U>(entry: &CapabilityEntry<U>) -> Option<&Map<String, Value>> {
    match entry.input_schema() {
        Value::Object(schema)
            if entry.effective_surfaces().allows(Caller::Mcp)
                && schema.get("type") == Some(&json!("object")) =>
        {
            Some(schema)
        }
        _ => None,
    }
}

/// Warn once at boot naming each mutating tool that is on MCP only because it keeps the default
/// `surfaces()`, which is every surface the crate compiles. The spec makes MCP part of that
/// default, so turning the feature on puts such a capability on MCP with no change to it.
pub(crate) fn warn_default_tools<U>(registry: &Registry<U>) {
    let names: Vec<&str> = registry
        .entries()
        .filter(|entry| {
            entry.mutates() && entry.surfaces() == Surfaces::all() && tool_schema(entry).is_some()
        })
        .map(CapabilityEntry::name)
        .collect();
    if !names.is_empty() {
        tracing::warn!(
            capabilities = names.join(", ").as_str(),
            "capabilities: these mutating capabilities are MCP tools because they keep the \
             default `surfaces()`, which includes `mcp` with the `mcp` feature; return the \
             surfaces each one should have from `surfaces()`, or leave `mcp` out of \
             `CAPABILITIES_SURFACES`"
        );
    }
}

impl<U: Actor> McpServer<U> {
    /// The server at `/{prefix}/mcp`, for a normalized `prefix`.
    pub(crate) fn new(
        bus: CapabilityBus<U>,
        tokens: Arc<dyn TokenResolver<U>>,
        prefix: &str,
    ) -> Self {
        Self {
            bus,
            tokens,
            path: format!("/{prefix}/mcp"),
        }
    }

    /// Add the endpoint to `router`. GET and DELETE are routed too, so they answer `405`.
    pub(crate) fn register(&self, router: &mut Router) {
        let server = self.clone();
        router.on(
            &[Method::POST, Method::GET, Method::DELETE],
            &self.path,
            move |request: RawRequest| server.clone().serve(request),
        );
    }

    async fn serve(self, request: RawRequest) -> Response {
        if request.method() != Method::POST {
            return Response::new((
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, "POST")],
                "",
            ));
        }
        let (parts, body) = request.into_parts();
        let header = parts.headers.get(header::AUTHORIZATION);
        let user = match header
            .and_then(|value| value.to_str().ok())
            .and_then(bearer)
        {
            None => return unauthenticated(),
            Some(token) => match self.tokens.resolve(token).await {
                Ok(Some((user, Caller::Mcp))) => user,
                Ok(_) => return unauthenticated(),
                Err(error) => return failed(internal(error)),
            },
        };
        let mut loaded = Request::from_http(HttpRequest::from_parts(parts, body));
        let message = match loaded.load_input().await {
            Ok(()) => serde_json::from_slice::<Value>(loaded.content().map_or(&[][..], |b| b)),
            Err(error)
                if error.status() == StatusCode::BAD_REQUEST && bridge::read_as_json(&loaded) =>
            {
                return rpc_error(
                    StatusCode::BAD_REQUEST,
                    Value::Null,
                    PARSE_ERROR,
                    "Parse error",
                );
            }
            Err(error) => return error.into_response(),
        };
        match message {
            Ok(message) => self.answer(message, user).await,
            Err(_) => rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                PARSE_ERROR,
                "Parse error",
            ),
        }
    }

    /// Answer one parsed message. A notification or a response gets `202` with no body.
    async fn answer(&self, message: Value, user: Arc<U>) -> Response {
        let Value::Object(mut message) = message else {
            return invalid_request();
        };
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return invalid_request();
        }
        let Some(method) = message.remove("method") else {
            if message.contains_key("result") || message.contains_key("error") {
                return accepted();
            }
            return invalid_request();
        };
        let Value::String(method) = method else {
            return invalid_request();
        };
        let Some(id) = message.remove("id") else {
            return accepted();
        };
        if !(id.is_string() || id.is_number()) {
            return invalid_request();
        }
        let params = message.remove("params").unwrap_or(Value::Null);
        let result = match method.as_str() {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.tools()),
            "tools/call" => self.call(params, user).await,
            _ => Err((METHOD_NOT_FOUND, format!("Method not found: {method}"))),
        };
        match result {
            Ok(result) => Response::new(Json(
                json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            )),
            Err((code, text)) => rpc_error(StatusCode::OK, id, code, &text),
        }
    }

    /// Every tool, in registration order: see [`tool_schema`].
    fn tools(&self) -> Value {
        let tools: Vec<Value> = self
            .bus
            .registry()
            .entries()
            .filter_map(|entry| {
                let mut schema = tool_schema(entry)?.clone();
                if entry.mutates() {
                    with_key_property(&mut schema);
                }
                Some(json!({
                    "name": entry.name(),
                    "description": entry.description(),
                    "inputSchema": schema,
                }))
            })
            .collect();
        json!({ "tools": tools })
    }

    /// Run the named tool. Its own failure is an `isError` result; only bad params are an error.
    async fn call(&self, params: Value, user: Arc<U>) -> Result<Value, (i64, String)> {
        let bad = |text: &str| (INVALID_PARAMS, text.to_string());
        let Value::Object(mut params) = params else {
            return Err(bad("Invalid params: an object is required."));
        };
        let Some(Value::String(name)) = params.remove("name") else {
            return Err(bad("Invalid params: name must be a string."));
        };
        let arguments = match params.remove("arguments") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(arguments @ Value::Object(_)) => arguments,
            Some(_) => return Err(bad("Invalid params: arguments must be an object.")),
        };
        Ok(
            match self
                .bus
                .invoke_value(&name, user, Caller::Mcp, arguments, None)
                .await
            {
                Ok(invoked) => {
                    let mut result = json!({
                        "content": [{ "type": "text", "text": invoked.data.to_string() }],
                        "isError": false,
                    });
                    // MCP requires `structuredContent` to be an object; other output is text alone.
                    if invoked.data.is_object() {
                        result["structuredContent"] = invoked.data;
                    }
                    result
                }
                Err(failure) => json!({
                    "content": [{ "type": "text", "text": failure_text(&failure) }],
                    "isError": true,
                }),
            },
        )
    }
}

/// The answer to `initialize`: the client's version when the server speaks it, else the latest.
fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
        .unwrap_or(PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

/// Add the optional `idempotency_key` property a mutating capability takes.
fn with_key_property(schema: &mut Map<String, Value>) {
    let properties = schema
        .entry("properties")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(properties) = properties {
        properties.insert(
            "idempotency_key".into(),
            json!({ "type": "string", "pattern": KEY_PATTERN }),
        );
    }
}

/// A failure's code, message and violations, as the text of an `isError` result.
fn failure_text(failure: &Failure) -> String {
    let violations: &[Violation] = &failure.violations;
    json!({
        "code": failure.code,
        "message": failure.message,
        "violations": violations,
    })
    .to_string()
}

/// `401` with a `Bearer` challenge: no token, or one that is unknown, expired or not `mcp`.
fn unauthenticated() -> Response {
    Response::new((
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(error_body(&Failure::new(
            ErrorCode::Unauthenticated,
            "Authentication required.",
        ))),
    ))
}

/// A failure before any message is read, as an `error` object with the failure's status.
fn failed(failure: Failure) -> Response {
    Response::new(Json(error_body(&failure))).with_status(failure.http_status)
}

/// The `error` object of a failure the transport answers, before any JSON-RPC message.
fn error_body(failure: &Failure) -> Value {
    json!({ "error": { "code": failure.code, "message": failure.message } })
}

fn invalid_request() -> Response {
    rpc_error(
        StatusCode::BAD_REQUEST,
        Value::Null,
        INVALID_REQUEST,
        "Invalid Request",
    )
}

fn accepted() -> Response {
    Response::new((StatusCode::ACCEPTED, ""))
}

fn rpc_error(status: StatusCode, id: Value, code: i64, message: &str) -> Response {
    Response::new(Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })))
    .with_status(status)
}
