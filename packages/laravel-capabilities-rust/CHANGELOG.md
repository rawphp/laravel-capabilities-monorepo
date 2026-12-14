# Changelog

All notable changes to `laravel-capabilities` (Rust crate) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
with **0.x pre-stable** expectations (breaking changes allowed without a major bump while major is 0).

Monorepo packaging policy (install paths, tags):  
https://github.com/rawphp/laravel-capabilities-monorepo/blob/main/docs/versioning.md

## [Unreleased]

## [0.14.0] - 2026-12-14

### Added

- **`agent` surface and `Caller::Agent`** (feature `agent`, `Surfaces::AGENT`, wire name
  `agent`, in `Surfaces::all()` when compiled, listed after `mcp`). It gives an app's own
  assistant every capability as a tool, with no LLM client dependency.
  `CapabilityBus::tools(user)` returns a `ToolDefinition` (`name`, `description`,
  `input_schema`) for each capability whose effective surfaces include `agent` and whose input
  is a JSON object; it serializes to the Anthropic Messages API `tools` shape. Listing does not
  run `authorize`, and `user` is reserved for per-user filtering. A mutating capability's schema
  gains the optional `idempotency_key` property, as on MCP. `CapabilityBus::call_tool(user,
  name, arguments)` runs the full pipeline as `Caller::Agent`, and
  `CapabilityBus::call_tool_with_key(user, name, arguments, idempotency_key)` takes the app's
  own key, such as the Messages API `tool_use.id`, which wins over the model's
  `idempotency_key`. No token row can say `agent`: `capabilities:token --caller=agent` is
  refused. With the feature on, a capability that keeps the default `surfaces()` is on `agent`,
  and boot logs a warning naming each such capability, listed by `tools` or not. The MCP boot
  warning now also names a capability that `tools/list` leaves out. It carries
  `surface = "mcp"`, and the agent warning carries `surface = "agent"`.
- **`web` surface and `Caller::Web`** (`Surfaces::WEB`, wire name `web`). Only server code
  passes it, from an app's session-authenticated web handler, so `authorize` can tell a
  signed-in browser from a token holder. No token row can say `web`:
  `Caller::from_token_value("web")` is `None` and `capabilities:token --caller=web` is refused.
  It needs no Cargo feature, adds no HTTP API routes and leaves `contract/wire/v1` unchanged.
  Surfaces are listed in the order `web, http, cli, artisan, job`, then `mcp`.
- **`DomainError::internal(message)`**: `internal`, HTTP 500, retryable, for an infrastructure
  failure in `run`. The caller gets a generic message; the detail is logged at error level with
  the capability's name, and its violations are dropped. The outcome is stored on the claimed
  idempotency key and replayed, so `retryable` means a new request with a fresh key may succeed.
  The failure may have come after `run` wrote something, so a keyed caller gets "The request
  could not be completed and may have partly run. Check before retrying with a new idempotency
  key."
  An unkeyed caller, whose outcome is not stored, gets "The request could not be completed and
  may have partly run. Check before retrying." A read-only capability wrote nothing, so its
  callers get "The request could not be completed. Retry later."
- **MCP server** (Cargo feature `mcp`): `Surfaces::MCP`, `Caller::Mcp` (wire name `mcp`) and
  `POST {prefix}/mcp` in the `api` group, registered when the `mcp` surface is on, even with
  `http` and `cli` off. Stateless JSON-RPC 2.0 over Streamable HTTP, written by hand with no MCP
  SDK: `initialize` (protocol `2025-03-26` or `2025-06-18`), `notifications/initialized`,
  `ping`, `tools/list` and `tools/call`. Tools are the capabilities the `mcp` surface allows; a
  mutating one's `inputSchema` gains an optional `idempotency_key`. A failed call is an
  `isError` tool result holding `{code, message, violations}`. Only a token whose caller is `mcp`
  authenticates there (`capabilities:token --caller=mcp`), and the HTTP API answers an `mcp`
  token `unauthenticated` on every route. `GET` and `DELETE` on the endpoint answer 405.
  The default `surfaces()` and the default `CAPABILITIES_SURFACES` include `mcp` with the
  feature, so turning it on makes every capability that keeps those defaults an MCP tool. Boot
  logs one warning naming each capability, read-only or not, that is a tool only for that
  reason.
- **`job` surface and `Caller::Job`** (`Surfaces::JOB`, wire name `job`), always compiled and in
  `Surfaces::all()`. No token row can say `job`. `CapabilityBus::dispatch(name, user, input,
  idempotency_key)` queues a `CapabilityJob` (`capability`, `user_id`, `input`,
  `idempotency_key`, a JSON payload) on the app's default queue as the job
  `capabilities.invoke`, and returns its key: the one given, else a string `idempotency_key`
  field of the input (removed from the queued input), else a new one for a mutating capability.
  It checks only that the capability exists and the key is valid; it does not authorize.
  Without `.sql(..)` it answers `not_configured`. It answers a `DispatchError` (`failure`,
  `idempotency_key`); a job the queue refused carries the key it would have run with, so a
  retried dispatch reuses it and the call runs once.
  With `.sql(..)`, the provider puts an `Arc<dyn JobInvoker>`, built from the bus and the
  `UserLoader`, in the container. The job resolves it, loads the user by the stored `user_id`
  (the dispatching user's `actor_id`, which the `UserLoader` must find users by) and calls the
  bus as `Caller::Job` with the stored key, which writes the usual audit line. A missing user,
  a user whose `actor_id` is another id (`JobError::UserMismatch`), a retryable failure the key
  already stores (`JobError::Stored`, such as `internal` from a mutating `run`, which the key
  would only replay) or a failure that is not retryable fails the job with no retry; any other
  retryable failure, or a user loader error, retries with the same key, after 10 seconds and then
  a minute. The job runs at most 3 times, because a key left `processing` answers a retryable
  `conflict` for ever, and a job that fails for good logs `capability job failed` at error level. `JobQueue`, `JobInvoker` and
  `JobError` are public for tests and custom queues (`CapabilityBus::with_jobs`,
  `CapabilityBus::job_invoker`). `CapabilityJob` and `JobError` are `#[non_exhaustive]`; build
  a job with `CapabilityJob::new(..)` and `.with_key(..)`.

### Changed

- **Breaking:** `mcp` is a reserved capability name, with or without the `mcp` feature: a
  capability named `mcp` now fails boot with `BootError::ReservedName`.
- **Breaking:** `Caller` is `#[non_exhaustive]`. A `match` on it outside the crate needs a
  wildcard arm.
- **Breaking:** the default of `CAPABILITIES_SURFACES` and `RegistryConfig::surfaces` is every
  surface the crate compiles (`web,http,cli,artisan,job`, plus `mcp` with the `mcp` feature), so
  `web` and `job` are on unless the env narrows them.
  A set value can only narrow that set; an unknown name still fails boot.
- The boot error for an unknown surface lists the known surfaces: `unknown surface "ftp" in
  config; known surfaces are web, http, cli, artisan and job`, or `web, http, cli, artisan, job and mcp`
  with the `mcp` feature.
- `capabilities:list` shows `web` among a capability's effective surfaces, and so does the
  `surfaces` array of the HTTP catalog (`GET /capabilities` and `GET /capabilities/{name}`),
  first, although no token can call `web`. Treat that array as an open set of names. The
  reference registry of `contract/wire/v1` enables only `http` and `cli`, so its cases do not
  change.

## [0.13.1] - 2026-12-11

### Changed

- Published to crates.io.

## [0.13.0] - 2026-12-11

Tagged on the monorepo only, where the crate's `Cargo.toml` still read `0.1.0`. Install it with
`--git https://github.com/rawphp/laravel-capabilities-monorepo --tag v0.13.0`. Tags on
`rawphp/laravel-capabilities-rust` start with the release after it.

### Added

- **Registry and `CapabilityBus`.** Capabilities are defined once with typed input and output,
  `authorize` and `run`, and registered on `CapabilitiesServiceProvider`. Every entry point
  invokes them through one pipeline: surfaces, JSON Schema validation, `authorize`,
  idempotency, `run`, output validation and an audit log line.
- **v1 HTTP capability API**, held to the monorepo's wire contract
  [`contract/wire/v1`](https://github.com/rawphp/laravel-capabilities-monorepo/tree/main/contract/wire/v1),
  which the Go `capabilities` CLI speaks. The caller comes from the token row, never from a
  client header.
- **Token and idempotency stores**, in memory and in SQL through `Db`, on MySQL 8 / MariaDB
  (`mysql`), PostgreSQL (`postgres`) and SQLite (`sqlite`). `LaravelDb` runs them on the app's
  connection.
- **Migrations** for the `capability_tokens` and `capability_idempotency` tables.
- **Commands:** `capabilities:token` (issue or revoke a token), `capabilities:list`,
  `capabilities:run` (invoke with caller `artisan`) and `capabilities:prune` (delete expired
  completed idempotency rows, scheduled daily).
- **Agent skill** at `skills/laravel-capabilities/SKILL.md`, for apps to copy into their own
  agent skills.
