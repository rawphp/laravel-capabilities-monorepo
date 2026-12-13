# laravel-capabilities (Rust)

Capabilities for [Laravel for Rust](https://crates.io/crates/laravel-rust) apps. You define a product operation once, with typed input and output, `authorize` and `run`. The crate then serves it on the v1 HTTP capability API that the Go `capabilities` CLI speaks. It also invokes it in process through `CapabilityBus`, from a queued job through `CapabilityBus::dispatch`, from `laravel capabilities:run`, and as an LLM tool of the app's own assistant (feature `agent`). Every entry point runs the same pipeline, which covers surfaces, JSON Schema validation, `authorize`, idempotency, output validation and an audit log line.

The crate is pre-stable (0.x). It is published on crates.io as [`laravel-capabilities`](https://crates.io/crates/laravel-capabilities), one version per release, and its source is mirrored to [rawphp/laravel-capabilities-rust](https://github.com/rawphp/laravel-capabilities-rust).

| | |
|---|---|
| **Is** | Capability registry for Laravel for Rust; typed input/output to JSON Schema; authorize, idempotency, audit log line; the v1 HTTP capability API; an MCP server (feature `mcp`); LLM tool definitions and tool calls for an app's own assistant (feature `agent`); token table and token command; in-process invoke; queued invoke |
| **Is not** | A port of the PHP core; an LLM client; a chat bot runtime; a second product CLI; a replacement for handlers, `Valid<T>` or `#[policy]` |

## Supported databases

Tokens and idempotency claims live in the app's SQL database. These dialects are supported:

| Dialect | Cargo feature |
|---|---|
| MySQL 8 | `mysql` |
| MariaDB | `mysql` |
| PostgreSQL | `postgres` |
| SQLite | `sqlite` |

The one real-engine check is RS-014, a manual run on MySQL 8 that is recorded on a pull request. On MariaDB, PostgreSQL and SQLite, tests check each statement and its parameters against a fake `Db` only: no run on a real engine is recorded for them.

MySQL has no conditional upsert, so on MySQL and MariaDB the idempotency claim is two statements, each atomic on its own. An `INSERT IGNORE` claims a new key. When the key already has a row, an `UPDATE` takes it over only if that row is completed and expired. PostgreSQL and SQLite claim with a single `INSERT … ON CONFLICT DO UPDATE … WHERE`.

The idempotency identity (actor type, actor id, capability and key) compares byte for byte on every dialect, so keys that differ only in case are different keys. A value that ends in a space is refused, because MySQL's binary collation ignores trailing spaces when it compares. On MySQL and MariaDB the `capability_idempotency` table is created as `utf8mb4` with the binary `utf8mb4_bin` collation for this, and its stored outcome is a `LONGTEXT`.

## Install

### 1. Add the crate

```sh
cargo add laravel-capabilities --features mysql
```

Enable the feature for your database: `mysql` (MySQL 8 or MariaDB), `postgres` or `sqlite`. The feature turns on Laravel for Rust's driver for that database, the crate's migrations and `LaravelDb`. Add `mcp` for the MCP server (see [MCP server](#mcp-server)), and `agent` to give the app's own assistant every capability as a tool (see [Agent tools](#agent-tools)). Each crates.io version matches a release tag; releases are tagged in lockstep with the other Laravel Capabilities packages.

To pin a commit that is not released yet, use a Cargo git dependency instead: `cargo add --git https://github.com/rawphp/laravel-capabilities-rust laravel-capabilities --rev <commit> --features mysql` (`--tag vX.Y.Z` pins a release tag). Tags on this repo start with the release after v0.13.0. v0.13.0 itself is tagged only on the monorepo and is not on crates.io: `cargo add --git https://github.com/rawphp/laravel-capabilities-monorepo laravel-capabilities --tag v0.13.0 --features mysql`.

### 2. Register the provider

Register your capabilities on the provider in `src/app.rs`. `.sql(..)` keeps tokens and idempotency rows in the database:

```rust
use std::sync::Arc;

use laravel_capabilities::{CapabilitiesServiceProvider, LaravelDb};

Application::configure()
    .with_providers(|providers| {
        providers.add(
            CapabilitiesServiceProvider::<User>::new()
                .add(crate::capabilities::CreateInvoice)
                .add(crate::capabilities::VoidInvoice)
                .sql(Arc::new(LaravelDb::new()), Arc::new(crate::capabilities::Users)),
        );
    })
```

- `LaravelDb::new()` uses the app's default connection. `LaravelDb::connection("name")` uses a named one.
- The second argument loads your user by the id a token row stores. The token resolver uses it, and so does `capabilities:run --user`:

  ```rust
  use std::sync::Arc;

  use laravel_capabilities::sql::UserLoader;
  use laravel_capabilities::{BoxFuture, StoreError};

  pub struct Users;

  impl UserLoader<User> for Users {
      fn find<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Arc<User>>, StoreError>> {
          Box::pin(async move {
              // Load the user with your own model code; Ok(None) means no such user.
              let user = crate::actions::users::find(id)
                  .await
                  .map_err(|error| StoreError::new(error.to_string()))?;
              Ok(user.map(Arc::new))
          })
      }
  }
  ```

- `User` implements `laravel_capabilities::Actor`, which needs `fn actor_id(&self) -> String`. The idempotency key's scope is that id. With `.sql(..)` it must fit 128 characters, and so must each capability name; a keyed call that does not fit fails with `internal`.
- `.sql(..)` replaces any `.tokens(..)` or `.idempotency(..)` passed before it. One passed after it wins. A `.tokens(..)` after `.sql(..)` also makes `capabilities:token` refuse to run, because the API no longer reads the table it writes.
- If you leave out `.sql(..)`, idempotency rows live in process memory. That is only good for tests and single-process development, and the provider logs a warning about it. Without `.sql(..)`, `capabilities:token` and `capabilities:run` also refuse to run, and `CapabilityBus::dispatch` answers `not_configured`, because they need its token table and user loader.

The provider:

- adds the nine capability routes to the `api` group when the `http` or `cli` surface is on;
- with the `mcp` feature, adds `POST {prefix}/mcp` to the `api` group when the `mcp` surface is on;
- puts `CapabilityBus<User>` in the container;
- with `.sql(..)`, puts the `Arc<dyn JobInvoker>` that runs a queued `CapabilityJob` in the container (see [Queued jobs](#queued-jobs));
- registers the `capabilities:*` commands;
- schedules `capabilities:prune` daily;
- with a database feature, registers the migrations below.

Boot fails on a duplicate, malformed or reserved capability name (`health`, `auth`, `approvals`, `mcp`; `mcp` is reserved with or without the feature). It also fails on an unknown surface in config.

### 3. Run the migrations

The provider adds two migrations to the app's migrator:

- `capability_tokens`: `id`, `user_id`, `name`, `caller`, `token_hash` (SHA-256 hex, unique), `expires_at`, `created_at`.
- `capability_idempotency`: one row per (actor type, actor id, capability, key), holding the request hash, the status (`processing` or `completed`), the stored outcome and `expires_at`.

```sh
laravel migrate
```

### 4. Issue a token

```sh
laravel capabilities:token 1 --name=laptop --caller=cli --expires=90d
```

- The token is 32 bytes from the OS CSPRNG. It is printed once; only its SHA-256 hash is stored.
- `--caller` is `cli` (the default) or `http`, or `mcp` with the `mcp` feature. Any other value is an error, `web` and `agent` included: a browser session or an in-process assistant never comes from a token. Without the feature, `mcp` is refused and an `mcp` row resolves to nothing.
- `--expires` takes days or hours (`90d`, `12h`). Without it the token never expires.
- `laravel capabilities:token --revoke <id>` deletes the token's row.

Log the Go CLI in with the token. The CLI adds `/capabilities` to the base URL itself, so the base URL is your app's URL plus the `api` group's prefix (`/api` by default), and the CLI needs `CAPABILITIES_PREFIX` left at `capabilities`. The CLI checks the token against `GET /capabilities`:

```sh
capabilities auth login --base-url https://app.example.com/api --token <token>
capabilities catalog
capabilities run create-invoice --input '{"customer_id":1,"amount_cents":500}'
```

### 5. Add the agent skill

The crate ships an agent skill at `skills/laravel-capabilities/SKILL.md`. It says where capabilities and actions go, how handlers invoke capabilities through the bus, and where authorization lives. Copy it into your app:

```sh
mkdir -p .agents/skills/laravel-capabilities
cp "$(cargo metadata --format-version 1 | jq -r '.packages[] | select(.name == "laravel-capabilities") | .manifest_path' | xargs dirname)/skills/laravel-capabilities/SKILL.md" .agents/skills/laravel-capabilities/
```

Then add one line to the Skills list in your app's `AGENTS.md`:

```md
- `laravel-capabilities` (`.agents/skills/laravel-capabilities/SKILL.md`): read before adding, changing or invoking a capability.
```

## Configuration

| Env | Default | Meaning |
|---|---|---|
| `CAPABILITIES_PREFIX` | `capabilities` | Route prefix inside the `api` group |
| `CAPABILITIES_SURFACES` | `web,http,cli,artisan,job`, plus `mcp` and `agent` with their features (every surface the crate compiles) | Globally enabled surfaces. Set, it can only narrow that set, and an unknown name fails boot. A capability's `surfaces()` can only narrow it further. With neither `http` nor `cli` set, the nine routes are not registered; the MCP route follows `mcp` alone |
| `CAPABILITIES_VALIDATE_OUTPUT` | `true` | Validate output against its schema. A failure returns `output_invalid` |
| `CAPABILITIES_IDEMPOTENCY_TTL_HOURS` | `24` | How long a completed idempotency row is kept |

## Commands

| Command | What it does |
|---|---|
| `laravel capabilities:token <user-id> --name=<n> [--caller=cli\|http\|mcp] [--expires=90d]` | Issue a token, printed once. `--revoke <id>` deletes one |
| `laravel capabilities:list` | Each capability with its effective surfaces and whether it mutates |
| `laravel capabilities:run <name> --user=<id> --input='<json>'` | Invoke through the bus with caller `artisan`. The output data is printed as JSON. Exit status is the failure code's CLI exit: 2 invalid input; 3 unauthenticated or forbidden; 4 approval required; 5 domain error, not found, conflict, invalid output, not configured or not supported; 6 rate limited; 1 anything else |
| `laravel capabilities:prune` | Delete expired completed idempotency rows. Scheduled daily; it never deletes a `processing` row |

## Idempotency and stuck keys

A mutating call with an `Idempotency-Key` claims a row after `authorize` succeeds and before `run`. The same key with the same input replays the stored outcome. The same key with different input returns `conflict`.

A `processing` row is never replaced or pruned, even after its TTL. A crash between `run` and storing the outcome may already have committed the mutation, so running it again could do it twice. That exact key keeps answering `conflict` (409, `retryable: true`). The Go CLI sends a fresh key on each `run`, so a stuck key only blocks a deliberate retry of that one request, with `--retry-last` or `--idempotency-key`.

To clear a stuck key, an operator first checks whether the mutation happened. If it did not, the operator deletes the row; if it did, the row is left alone or the request is retried with a new key. Find the row with:

```sql
SELECT * FROM capability_idempotency
WHERE status = 'processing' AND capability = 'create-invoice' AND idempotency_key = '<key>';
```

## Queued jobs

`CapabilityBus::dispatch` queues a call to run later, on the `job` surface as `Caller::Job`:

```rust
let bus = laravel::resolve::<CapabilityBus<User>>().await?;
let key = bus
    .dispatch("create-invoice", &user, json!({ "amount": 100 }), None)
    .await?;
```

- It pushes a `CapabilityJob` (`capability`, `user_id`, `input`, `idempotency_key`) onto the app's default queue, as the job `capabilities.invoke`. The payload is plain JSON. `CapabilityJob` is `#[non_exhaustive]`: build one with `CapabilityJob::new(capability, user_id, input)` and `.with_key(key)`.
- It checks only that the capability exists and that a given key is valid. It does not authorize, check surfaces or validate input: the job does all of that when it runs, so a permission revoked in between denies it.
- It picks the key as `invoke_value` does: the `idempotency_key` argument when non-empty, else a string `idempotency_key` field of the input, else a new UUID for a mutating capability, else none. The field is removed from the queued input either way. Every attempt of the job reuses the key, and `dispatch` returns it. Two dispatches with the same key run `run` once.
- It needs `.sql(..)` but no Cargo feature: without `.sql(..)`, `dispatch` answers `not_configured`.
- It answers a `DispatchError`, with the `failure` and the `idempotency_key`. Only a job the queue refused has a key, and its failure is `internal`, retryable. To retry, dispatch again with that key: a push that reached the queue after all and its retry then share the key, so `run` runs once.

When the job runs, it loads the user with the `UserLoader` given to `.sql(..)`, by the `user_id` it stored, and calls the bus as `Caller::Job` with the stored key. The run writes the usual audit line.

The job stores the dispatching user's `Actor::actor_id` as `user_id`, so the `UserLoader` must find each user by their `actor_id`. A user found whose `actor_id` is another id fails the job with `JobError::UserMismatch`, before `authorize`.

| Outcome | What the job does |
|---|---|
| Success | Done |
| The user no longer exists, or has another `actor_id` | Fails, with no retry |
| A retryable failure stored under the job's key (`internal` from a mutating `run`) | Fails, with no retry (`JobError::Stored`). The key replays the stored failure on every attempt and never runs `run` again. The failure says the call may have partly run: check what it did, then dispatch it again with a new key |
| Any other retryable failure (`internal` from a read-only `run`, a `processing` key's `conflict`), or the user loader errors | Goes back on the queue and runs again with the same key. A read-only `run` runs again; a mutation that already completed replays its stored outcome |
| Any other failure (`forbidden`, `validation_failed`, a domain error, …) | Fails, with no retry |

`JobError` is `#[non_exhaustive]`: a `match` on it outside this crate needs a wildcard arm.

The job runs at most 3 times. A key left `processing` by a crash keeps answering a retryable `conflict` (see [Idempotency and stuck keys](#idempotency-and-stuck-keys)), so the job stops after its third attempt. The second attempt waits 10 seconds and the third a minute, so a short outage, or a key that another worker still holds `processing` for the same call, has time to clear. A job that fails for good logs `capability job failed` at error level, with the capability, the user id, the key and the error.

## MCP server

With the `mcp` feature and the `mcp` surface on, `POST /api/{prefix}/mcp` is an MCP server over Streamable HTTP. It is stateless: each POST carries one JSON-RPC 2.0 message and gets one JSON answer, with no session and no SSE stream. It needs no MCP SDK.

**Turning on the feature exposes capabilities that keep the default `surfaces()`.** That default is every surface the crate compiles, and `CAPABILITIES_SURFACES` defaults to the same set, so with the `mcp` feature every such capability becomes an MCP tool that any `mcp` token holder can call, as long as its `authorize` lets `Caller::Mcp` through. An `authorize` written for the older callers, with a `_ => Allow` arm or a `caller != Caller::Web` check, lets it through. Before you turn the feature on, return the surfaces each capability should have from `surfaces()`, or leave `mcp` out of `CAPABILITIES_SURFACES`. At boot, the crate logs one warning naming each capability, read-only or not, that is on `mcp` only because of the default. That includes a capability whose input is not an object, which `tools/list` leaves out: `tools/call` still reaches it by name. `tools/call` always sends a JSON object, so it runs such a capability only when its input schema accepts one, as an optional struct's does. A `()` input fails validation there before `authorize`.

- Only a token whose row says `mcp` authenticates. Any other token, or none, gets 401 with `WWW-Authenticate: Bearer` before the body is read. The HTTP API answers an `mcp` token `unauthenticated` on every route.
- `GET` and `DELETE` answer 405.
- `initialize` answers the protocol version the client asked for when it is `2025-03-26` or `2025-06-18`, else `2025-06-18`. `notifications/initialized` and any other notification get 202 with no body. `ping` answers `{}`.
- `tools/list` lists each capability whose effective surfaces include `mcp` and whose input is a JSON object, with `name`, `description` and `inputSchema`. MCP requires an object schema, so a capability with any other input (`()`, a list, a string) is not a tool. A mutating capability's schema gains an optional `idempotency_key` string, which `tools/call` passes to the bus as the key.
- `tools/call` invokes the bus as `Caller::Mcp`. Success is one text item holding the output JSON, plus `structuredContent` when the output is a JSON object (MCP allows nothing else there). A failure, an unknown tool included, is a result with `isError: true` and a text item holding `{code, message, violations}`.
- An unknown method is `-32601`, a body that is not JSON is `-32700`, a message that is not a JSON-RPC 2.0 request is `-32600`, and bad `tools/call` params are `-32602`.

Issue the client a token with `laravel capabilities:token <user-id> --name=<n> --caller=mcp`.

## Agent tools

With the `agent` feature, the `agent` surface gives an app's own assistant every capability as a tool. The crate holds no LLM client and adds no dependency for it: the app sends the tool definitions to its model and passes each tool call back to the bus.

```rust
let bus = laravel::resolve::<CapabilityBus<User>>().await?;
let user = Arc::new(user);
// The `tools` array of an Anthropic Messages API request.
let tools = serde_json::to_value(bus.tools(user.clone()))?;
// ... the model answers with a `tool_use` block: an `id`, a `name` and an `input` object.
// Its `id` is the idempotency key, so a tool call the app replays runs `run` once.
let result = bus.call_tool_with_key(user, &name, input, Some(&id)).await;
```

- `CapabilityBus::tools(user)` returns a `ToolDefinition` (`name`, `description`, `input_schema`) for each capability whose effective surfaces include `agent` and whose input is a JSON object, in registration order. It serializes to an entry of the Anthropic Messages API `tools` array. That API requires an object schema, so a capability with any other input (`()`, a list, a string) is not listed, although `call_tool` still runs it by name. A mutating capability's schema gains an optional `idempotency_key` string, as on MCP.
- Listing does not run `authorize`, so the list can name a tool that `call_tool` then refuses for this user. `user` is reserved for filtering the list per user and is not read yet.
- `CapabilityBus::call_tool(user, name, arguments)` runs the full pipeline as `Caller::Agent`: surface check, schema validation, `authorize`, idempotency, `run`, output validation and the audit line. A string `idempotency_key` in `arguments` is the key and is removed before validation, so a call the model retries with the same key runs `run` once. It answers `Result<Invoked, Failure>`: give the model the output data, or the failure's code and message, as the tool result.
- `CapabilityBus::call_tool_with_key(user, name, arguments, idempotency_key)` is `call_tool` with the app's own key. For a mutating tool, pass the Messages API `tool_use.id`: the model may send no key, and the app may replay a turn. The app's key wins over an `idempotency_key` in `arguments`, which is still removed. With `None` or an empty key, the one in `arguments` is the fallback. A key that is not 1 to 128 of `A-Z a-z 0-9 . _ : -` fails validation before `authorize`.
- No token row can say `agent` and no route serves it, so only server code reaches it.

**Turning on the feature puts capabilities that keep the default `surfaces()` on `agent`.** As with `mcp`, that default is every surface the crate compiles, and `CAPABILITIES_SURFACES` defaults to the same set. Such a capability is a tool that `call_tool` runs whenever its `authorize` lets `Caller::Agent` through. Return the surfaces each capability should have from `surfaces()`, or leave `agent` out of `CAPABILITIES_SURFACES`. At boot, the crate logs one warning naming each capability, read-only or not, that is on `agent` only because of the default. That includes a capability whose input is not an object: `tools` leaves it out, but `call_tool` runs it by name.

## Caller

The caller comes from the token row (`cli`, `http`, or `mcp` with the feature) or from server code (`Caller::Web`, `Caller::Http`, `Caller::Cli`, `Caller::Artisan` passed to `CapabilityBus::invoke`). `capabilities:run` is always `artisan`, a queued `CapabilityJob` is always `job`, and `CapabilityBus::call_tool` is always `agent`. The `X-Capabilities-Caller` header is ignored, so a client can never pick its own caller.

| Surface | Caller | Who passes it |
|---|---|---|
| `web` | `Caller::Web` | An app's session-authenticated web handler. No token row can say `web` |
| `http` | `Caller::Http` | A token whose row says `http`, or server code |
| `cli` | `Caller::Cli` | A token whose row says `cli` (the Go CLI), or server code |
| `artisan` | `Caller::Artisan` | `capabilities:run`, or server code |
| `job` | `Caller::Job` | A `CapabilityJob` queued with `CapabilityBus::dispatch`. No token row can say `job` |
| `mcp` | `Caller::Mcp` | A token whose row says `mcp`, at the MCP endpoint only. Needs the `mcp` feature |
| `agent` | `Caller::Agent` | `CapabilityBus::call_tool`, from an app's own assistant. No token row can say `agent`. Needs the `agent` feature |

- `web` lets `authorize` tell a signed-in browser from a token holder, for example so that only a browser may create a token. It needs no Cargo feature and is always compiled. It is Rust-only: PHP web code calls capabilities as `http`. It adds no HTTP API routes or cases, and `contract/wire/v1` is unchanged. A capability's effective surfaces include `web` wherever it is on, so the `surfaces` array of the HTTP catalog (`GET /capabilities` and `GET /capabilities/{name}`) lists `web` first, as `capabilities:list` does, although no token can call it. Treat that array as an open set of names.
- `job` is always compiled and in the default surfaces, so a capability that keeps the default `surfaces()` can be dispatched. Only server code calls `dispatch`, and the job re-runs `authorize` as `Caller::Job`. Leave `job` out of a capability's `surfaces()`, or out of `CAPABILITIES_SURFACES`, to refuse it.
- `Caller` is `#[non_exhaustive]`, because later releases add surfaces. A `match` on it outside this crate needs a wildcard arm.

## Errors from `run`

`run` returns a `DomainError`:

| Constructor | Code | HTTP | Use |
|---|---|---|---|
| `DomainError::new(message)` | `domain_error` | 422 | A business rule refused the input |
| `DomainError::not_found(message)` | `not_found` | 404 | A resource the input names does not exist in the actor's scope |
| `DomainError::conflict(message)` | `conflict` | 409 | The resource's state does not allow the operation |
| `DomainError::internal(message)` | `internal` | 500, `retryable: true` | An infrastructure failure, such as a database error |

The message of the first three reaches the caller. The message of `internal` never does: the caller gets a generic message, and the detail is logged at error level with the capability's name. Like every outcome of `run`, an `internal` failure is stored on the claimed idempotency key and replayed, so that key does not run `run` again while its row is kept. `retryable` means a new request with a fresh key may succeed. The failure may have come after `run` wrote something, so a keyed call gets "The request could not be completed and may have partly run. Check before retrying with a new idempotency key.", and its replays get the same. An unkeyed call stores nothing and gets "The request could not be completed and may have partly run. Check before retrying." A read-only capability wrote nothing, so its callers get "The request could not be completed. Retry later." Violations added to an `internal` error are dropped with its message.

## Development

From `packages/laravel-capabilities-rust`:

```sh
cargo fmt --check
cargo clippy --all-targets --features mysql,postgres,sqlite,mcp,agent -- -D warnings
cargo test --features mysql,postgres,sqlite,mcp,agent
cargo llvm-cov --features mysql,postgres,sqlite,mcp,agent --ignore-filename-regex 'src/laravel_db\.rs' --fail-under-lines 95
```

Tests are unit tests against in-memory stores and a fake `Db`, with no database and no server. The exceptions are `tests/app.rs` and `tests/mcp.rs` (feature `mcp`), which boot an in-process app with no network or SQL. The wire contract this crate replays lives in `tests/fixtures/wire/v1/`, synced from the monorepo's `contract/wire/v1` ([source](https://github.com/rawphp/laravel-capabilities-monorepo/tree/main/contract/wire/v1)).
