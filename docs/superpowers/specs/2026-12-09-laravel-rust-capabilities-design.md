# Design: capabilities for Laravel for Rust

**Status:** Approved for implementation planning (revision 3; council of Claude Fable 5.2, Gemini 4 Neon, Grok, GPT-6.2 Astra and GLM 5.3, 3 rounds, unanimous)
**Date:** 2026-12-09
**Packages:** new `laravel-capabilities` crate (`packages/laravel-capabilities-rust`), `rawphp/laravel-capabilities` (fixture replay test), `rawphp/capabilities-cli` (fixture decode test, no behaviour change)
**Related:** `docs/spec.md` D-005, D-009, D-014, D-017, D-018, D-022. Laravel for Rust 0.3 `docs/packages.md`, `docs/authentication.md`.

## Summary

Bring the capability bus to Laravel for Rust apps by porting the **HTTP wire contract**, not the PHP code. A new Rust crate gives a Laravel for Rust app a capability registry, the same `/capabilities` HTTP API, and the same error envelope. The existing Go CLI then works against a Rust app with no behaviour change.

Two implementations of one contract will drift unless something holds them together. So the first deliverable is a set of language-neutral wire fixtures that the PHP core and the Rust crate both replay in CI, and that the Go CLI decodes. Rust code comes second.

### One-liner

> Same `capabilities` CLI, same envelope, same rules. The server happens to be Rust.

## Why port the contract and not the code

- The PHP core is about 24.5k lines across 188 files and is still 0.x. A line-by-line port would be a second moving target.
- The Go CLI already proves the seam. It only speaks HTTP to the route table in `RouteTable.php` and checks `data.api_version` on `GET /capabilities/health`.
- Several PHP pieces have no Rust counterpart: `laravel/ai`, `laravel/mcp` and Sanctum. The Rust crate has to make different choices there anyway.
- Laravel for Rust has its own idioms (explicit provider registration, `#[policy]`, typed `Section` config). A port that ignores them would feel foreign in a Rust app.

## Goals and non-goals

### Goals

1. A Laravel for Rust app can define a capability once as a Rust type and invoke it over HTTP, from the product CLI, and from in-process code under one `run()`.
2. `capabilities auth login --token`, `catalog`, `describe` and `run` from the current Go CLI work against a Rust app with no CLI behaviour change.
3. Wire behaviour is pinned by shared fixtures that both servers pass.
4. The app gets an obvious place for capabilities (`src/capabilities/`) and an agent skill that says how to write one.

### Non-goals (v1)

- Porting the AI sibling (`laravel-capabilities-ai`) or messaging sibling.
- Device-code or browser OAuth login. v1 issues personal access tokens from a console command.
- Approvals (D-006), rate limits (D-013), scope resolver and tenants (D-003), job surface (D-002), MCP, `X-Capabilities-Caller` downgrade. Phase 3 later adds the job surface and MCP.
- Mirroring into a split repo, or a crates.io release. Apps install from the monorepo with a Cargo git dependency (Cargo finds the package by name inside the repo). The empty public repo `rawphp/laravel-capabilities-rust` exists as the future split target; adding it to `split-packages.yml` waits until the crate is ready to publish. The split repo and crates.io release later shipped in v0.13.1.
- Byte-identical JSON Schema between PHP and Rust. Schemas must agree on behaviour, which the schema vectors below check.

## Package layout

| | |
|---|---|
| Monorepo path | `packages/laravel-capabilities-rust` |
| Crate name | `laravel-capabilities` (lib name `laravel_capabilities`, so it never clashes with the app's own `src/capabilities/` module) |
| Install | `cargo add --git https://github.com/rawphp/laravel-capabilities-monorepo laravel-capabilities` |
| Depends on | `laravel-rust = { version = "0.3", default-features = false, features = ["database"] }` (the plan confirms routing and console are not behind `default`), `serde`, `serde_json`, `schemars` 1.x, `jsonschema`, `sha2`, `rand` (OS CSPRNG), `uuid` |
| Rust | edition 2024, `rust-version = "1.99"` (matches the Laravel for Rust skeleton) |

The README "Scope" section gets a fifth is / is-not row:

| | |
|---|---|
| **Is** | Capability registry for Laravel for Rust; typed input/output to JSON Schema; authorize, idempotency, audit log line; the v1 HTTP capability API; token table and token command; in-process invoke |
| **Is not** | A port of the PHP core; an LLM client; an MCP server (until the phase 3 `mcp` release, which moves it to **Is**); a chat bot runtime; a second product CLI; a replacement for handlers, `Valid<T>` or `#[policy]` |

## Wire contract fixtures (deliverable 1)

### Where they live

The canonical set lives at monorepo root. All development happens in the monorepo; package repos are one-way mirrors pushed by `split-packages.yml`, so the monorepo always holds the editable copy.

```text
contract/wire/v1/
  README.md              # case shape, matcher rules, how to add a case
  error-codes.json       # code -> default http_status, cli_exit, retryable (from ErrorCodeMap.php)
  reference-catalog.md   # the reference capabilities every implementation defines for replay
  schema-vectors.json    # inputs per reference capability, each marked accept or reject
  schemas/php.json       # the reference catalog schemas PHP emits (phase 1)
  schemas/rust.json      # the reference catalog schemas Rust emits (phase 2)
  cases/*.json
```

`tools/sync_wire_fixtures.py` copies the whole directory into each consumer (`packages/laravel-capabilities/tests/Fixtures/wire/v1/`, `packages/capabilities-cli/internal/api/testdata/wire/v1/`, `packages/laravel-capabilities-rust/tests/fixtures/wire/v1/`). CI fails if any copy differs. Package docs point at their own copy, never at monorepo root.

`error-codes.json` is test data, not a runtime file. It holds each code's **default** status, exit and `retryable`. Each implementation keeps its own map in code and has a unit test asserting its defaults equal the file. Two overrides live outside the file: an in-flight `conflict` is `retryable: true`, and `DomainError` may raise `domain_error` from 422 to 409. Cases pin an override only where they cover it.

### Reference catalog

Pure capabilities with fixed outputs that exist only in each implementation's replay registry:

| Name | Surfaces | Behaviour |
|---|---|---|
| `ref-echo` | http, cli | Read-only. Returns its input |
| `ref-create` | http, cli | Mutating. Typed input with required int, bounded string, nullable string, nested object, list. Returns a counter that increments per `run`, so a replay is visible |
| `ref-http-only` | http | Mutating. Used for surface filtering and surface deny |
| `ref-forbidden` | http, cli | `authorize` always denies |
| `ref-domain-error` | http, cli | `run` returns `domain_error` (422) |
| `ref-bad-output` | http, cli | `run` returns output that fails its output schema |

### Case shape

A case is one or more steps sharing state (store, tokens, counters). `{{key:NAME}}` in a request is a value generated once per case and reused by every step that names it.

```json
{
  "name": "invoke-idempotent-replay",
  "given": { "tokens": { "a": { "user": 1, "caller": "cli" } } },
  "steps": [
    {
      "request": { "method": "POST", "path": "/capabilities/ref-create", "token": "a",
                   "headers": { "Idempotency-Key": "{{key:k1}}" }, "body": { "...": "..." } },
      "expect": { "status": 200, "body": { "ok": true, "data": { "count": 1 },
                  "meta": { "idempotent_replay": false } } }
    },
    {
      "request": { "same_as_step": 0 },
      "expect": { "status": 200, "body": { "ok": true, "data": { "count": 1 },
                  "meta": { "idempotent_replay": true } } }
    }
  ]
}
```

### Matcher rules

- Objects in `expect.body` are **subsets**. Every key listed must match; keys not listed are ignored. Recording never copies fields the contract doesn't promise (`meta.stages`, etags, the full health report).
- `data.capabilities` is matched as the **exact set** of `name` values in the case: an extra or a missing name fails. `violations` compare as a set keyed on `field`. Every other array matches element for element.
- Fields a case should pin: HTTP status, `ok`, `error.code`, `error.http_status`, `error.cli_exit`, `error.retryable`, `violations[].field`, `meta.caller`, `meta.capability`, `meta.idempotent_replay`, `data.api_version`, `data.capabilities[].name`, and `data` on success.
- `{{string}}` matches any non-empty string; `message` and `request_id` always use it. `{{schema}}` matches any JSON object. Schema content is tested by the schema vectors below, not by cases.
- `violations[].field` uses the PHP format (dot path, `lines.0.amount`). For a missing required property or a disallowed extra property, the field is that property's own path, not its parent's.

### Schemas and the Go CLI

The Go CLI validates input locally with its own code (`internal/run/validate.go`). It checks `type` when it is a single string, `format`, `required`, `properties` and `items`, and ignores every other keyword, including `$ref`, type arrays, `minimum` and `enum`. A schema outside that set can't break the CLI. It only gets less local checking, and the server still validates everything.

The property that matters is: **the CLI never rejects an input the server would accept.** v1 pins it with data:

- `schema-vectors.json` holds inputs for each reference capability, each marked `accept` or `reject`.
- `schemas/php.json` and `schemas/rust.json` are the reference catalog schemas each server emits. Each server's unit test asserts its emitted catalog equals its snapshot, and that its own validation gives every vector its marked verdict.
- The Go unit test runs `validate.go` over each snapshot. Every `accept` vector must pass locally. A `reject` vector may pass locally, since the server catches it, but the Go test reports which ones the CLI catches so coverage is visible.

The Rust crate configures `schemars` to inline subschemas and emit draft 2020-12 `$schema` at the root, as PHP's `CapabilityData` does. Inlining gives nested fields local checks in the CLI instead of none.

### Cases (v1)

| Case | Pins |
|---|---|
| `health` | Token required by default; `data.api_version = 1` |
| `list` | `meta.caller` for a `cli` token, names visible to `cli` |
| `list-surface-filtered` | An `http` token sees `ref-http-only`; a `cli` token does not |
| `list-include-schemas` | `?include_schemas=1` returns `input_schema`/`output_schema` |
| `list-unauthenticated` | Bad token returns the `unauthenticated` envelope, not a framework 401 body |
| `describe`, `describe-hidden`, `describe-unknown` | Schema shape; a capability hidden from the caller's surface is `not_found`, same as unknown |
| `invoke-success`, `invoke-unknown`, `invoke-unauthenticated` | Success envelope; unknown name on POST is `not_found`; bad token on POST is `unauthenticated` |
| `invoke-surface-not-allowed` | `cli` token on `ref-http-only` with an **invalid** body returns `forbidden`, not `validation_failed`, which pins surface before validation |
| `invoke-validation-failed` | Multiple violations, including missing required and extra property |
| `invoke-forbidden`, `invoke-domain-error`, `invoke-output-invalid` | Codes, statuses, exits. Each replay harness also asserts on its fake that `ref-forbidden`'s `run` was never called |
| `invoke-idempotent-replay` | Same key, same body replays with the count unchanged |
| `invoke-idempotency-conflict` | Same key, different body after a completed call is `conflict`, `retryable: false` |
| `invoke-idempotency-same-user-two-tokens` | Key scope is the user, not the token: second token replays |
| `invoke-idempotency-bad-key` | A key outside `[A-Za-z0-9._:-]{1,128}` is `validation_failed` |
| `invoke-no-key` | A mutating call without a key runs, and a repeat runs again |

### Recording and replay

Cases are recorded from the PHP core, trimmed to the subset rules, and reviewed by hand before they land. Recording freezes behaviour, so each case gets a one-line reason in its file.

- **PHP:** a new unit test replays every case through `CapabilityController` backed by the **real** `CapabilityRegistry` and `InvokePipeline`, with the reference catalog and in-memory stores. No mocked registry, so the test exercises the pipeline and not just envelope formatting.
- **Go CLI:** a unit test decodes every `expect.body` with the CLI's own envelope types (a `{{schema}}` placeholder decodes as an empty object) and runs the schema-vector check above. That's the CLI's automated compatibility check. RS-014 adds a manual end-to-end run.
- **Rust:** replays every case through `Api::handle` (below).

A breaking change to a pinned field bumps `RouteTable::API_VERSION` and creates `contract/wire/v2/`. The Go CLI's `APIVersion` follows.

### Authorize before the idempotency claim (PHP matches Rust since #171)

When this design was written, `PipelineStages::ordered()` ran the PHP idempotency lookup **before** `authorize`, so a stored result could be replayed to a caller who would now be denied. Since #171 PHP authorizes before the idempotency claim, as Rust does (below): a caller whose access was revoked gets `forbidden`, not a replay, in both. No v1 case pins the behaviour yet; the case lands with the shared wire fixture.

## Rust design

### Defining a capability

Illustrative. Exact `schemars` attribute names and the policy call are settled in the plan.

```rust
// src/capabilities/create_invoice.rs (in the app)
use laravel_capabilities::prelude::*;
use crate::models::User;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[schemars(range(min = 1))]
    pub customer_id: i64,
    #[schemars(range(min = 1))]
    pub amount_cents: i64,
    #[schemars(length(min = 3, max = 3))]
    pub currency: String,
    pub memo: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct Output {
    pub invoice_id: i64,
}

pub struct CreateInvoice;

impl Capability<User> for CreateInvoice {
    const NAME: &'static str = "create-invoice";
    const DESCRIPTION: &'static str = "Create an invoice for a customer.";
    type Input = Input;
    type Output = Output;

    fn surfaces() -> Surfaces {
        Surfaces::HTTP | Surfaces::CLI
    }

    async fn authorize(&self, cx: &Invocation<User>, input: &Input) -> Decision {
        cx.user().can("create", Invoice::for_customer(input.customer_id)).await.into()
    }

    async fn run(&self, cx: &Invocation<User>, input: Input) -> Result<Output, DomainError> {
        let invoice = actions::invoices::create(cx.user(), input).await?;
        Ok(Output { invoice_id: invoice.id })
    }
}
```

Rules:

- `Capability<U>` and `Invocation<U>` are generic over the app's user type, so `cx.user()` returns `&U` with no downcast. The registry erases `U` behind `Arc<dyn ErasedCapability<U>>`.
- `authorize` has no default, so every capability must say who may call it. A capability without it does not compile.
- `run` is the only mutation path. It should call app code in `src/actions/`.
- `Input` must be `Serialize + DeserializeOwned + JsonSchema`. In-process callers pass a typed `Input`; the bus serializes it and runs the same schema validation as HTTP, so no entry point skips the rules.
- `surfaces()` defaults to `Surfaces::all()`, every surface the crate was built with (the three v1 surfaces; phase 3 adds more), and can only narrow.
- `mutates()` defaults to `true`. Read-only capabilities return `false` and skip idempotency.
- `DomainError` is limited to D-018 codes: `domain_error` (422 by default, 409 selectable), `not_found`, `conflict`, and from phase 3 `internal`. Its message and optional violations go into the envelope.

### Surfaces and callers (v1)

v1 surfaces are `http`, `cli` and `artisan`. Config holds the globally enabled set (default all three; from phase 3, every compiled surface). A capability's effective surfaces are its own `surfaces()` intersected with the global set. The registry checks this on every entry point (HTTP, console, in-process), not only in the HTTP layer.

| Entry point | Caller |
|---|---|
| Token row with `caller = 'cli'` | `cli` |
| Token row with `caller = 'http'` | `http` |
| Token row with `caller = 'mcp'` (phase 3) | `mcp`, at `POST {prefix}/mcp` only. The HTTP API rejects it as `unauthenticated` |
| Token row with any other value | Rejected as `unauthenticated` (fail closed) |
| `CapabilityBus<U>::invoke` in app code | The `Caller` enum value the server code passes (`Http`, `Cli`, `Artisan`; phase 3 adds `Web`, `Mcp`, `Job` and `Agent`). Nothing from the request is copied into it |
| `laravel capabilities:run` | `artisan` |

`X-Capabilities-Caller` is ignored in v1. That's the safe subset of D-022: a client claim can never raise privilege.

### Registration

```rust
// src/app.rs
Application::configure()
    .with_providers(|providers| {
        providers.add(
            laravel_capabilities::CapabilitiesServiceProvider::<User>::new()
                .add(crate::capabilities::CreateInvoice)
                .add(crate::capabilities::VoidInvoice),
        );
    })
```

One registration path, no auto-discovery. Boot fails on a duplicate name, on a name outside `[a-z0-9][a-z0-9-]*`, and on the reserved names `health`, `auth` and `approvals` (phase 3 adds `mcp`), which would collide with fixed routes. This replaces D-017's attribute discovery for Rust: Rust has no runtime reflection, and Laravel for Rust's own rule is "see every package in one place". No `with_auth` change is needed (see Auth).

### Invoke pipeline (v1)

```text
bearer token
  → resolve token → user + caller              → unauthenticated
  → look up name                               → not_found
  → effective surface allows caller?           → forbidden
  → read Idempotency-Key (header wins over body
    `idempotency_key`, which is removed before
    validation); bad format                    → validation_failed
  → JSON Schema validate (portable)            → validation_failed
  → deserialize Input                          → validation_failed
  → authorize(Input)                           → forbidden   (no idempotency row written)
  → idempotency claim (mutating + key present) → replay | conflict
  → run(Input)                                 → domain_error
  → validate Output (D-014, default on)        → output_invalid
  → store outcome on the claimed row
  → audit line (tracing, best effort)
  → envelope (D-018)
```

HTTP, `CapabilityBus<U>::invoke` and `laravel capabilities:run` are **one pipeline**. HTTP enters at token resolution. The bus and the console command supply the user and the `Caller`, and enter at the name lookup. From there every entry point runs the same stages, and the "run" stage is the only call to `run`. The bus accepts an optional idempotency key with the same rules as HTTP.

Outcomes from `run` and output validation (`domain_error`, `output_invalid`) are stored on the claimed row before the envelope is built, the same as a success.

Nothing before `run` calls `run` on failure. The order up to validation matches PHP (`CapabilityRegistry::invoke` checks name, then surface, then runs the pipeline). Authorize runs before the idempotency claim, which PHP also does since #171.

### Idempotency (D-005)

- Trait `IdempotencyStore` with a SQL implementation (migration `capability_idempotency`) and an in-memory one.
- Key identity is (actor type, actor id, capability name, key), as in PHP's `IdempotencyStore`. The actor is the authenticated user. The token is not part of the identity. v1 has no tenant column.
- The request hash is SHA-256 of canonical JSON of the validated input: object keys sorted, list order kept, defaults applied. This matches PHP's `RequestHash`.
- **Claim:** after `authorize` succeeds, one atomic statement either inserts a `processing` row or replaces an **expired completed** row for that identity. If it changes no row, the claim is lost and `run` is not called. The caller gets the answer for the row that is there:
  - `processing` (in flight, or left by a crash): `conflict`, 409, exit 5, `retryable: true`.
  - Completed, same hash: replay the stored outcome. A success envelope carries `meta.idempotent_replay = true`.
  - Completed, different hash: `conflict`, 409, exit 5, `retryable: false`.
- **Store:** once `run` has been called, the outcome (success, `domain_error`, `output_invalid`, and from phase 3 `internal`) is stored on the row, so that key never runs again while the row lives.
- **Crash:** a `processing` row is never replaced, even after its TTL. A crash between `run` and the store may have committed the mutation, so re-running could do it twice. That exact key stays in `conflict`. The CLI sends a fresh key on each new `run` unless the user passes `--retry-last` or `--idempotency-key`, so a stuck key blocks only a deliberate retry of that one request.
- **No key:** a mutating call without a key runs without protection, matching PHP's default. The CLI always sends one.
- **Expiry and prune:** completed rows expire after `CAPABILITIES_IDEMPOTENCY_TTL_HOURS` (default 24). The provider registers a daily scheduled task that deletes expired completed rows, so the table doesn't grow without bound. It never deletes `processing` rows.

### Auth

v1 ships what the CLI's `--token` login needs and nothing more:

- Migration `capability_tokens`: `id`, `user_id` (the app's user key, no foreign key declared), `name`, `caller`, `token_hash` (SHA-256 hex, unique), `expires_at` (null means no expiry), `created_at`.
- Trait `TokenResolver<U>`: bearer token in, `(U, Caller)` or nothing out. The SQL implementation hashes the token, loads the row, rejects expired rows and unknown `caller` values, and loads the user. A token whose user row no longer exists is `unauthenticated`. Tests use an in-memory implementation. `resolve` is a read with no side effects, called once per request; HTTP invoke calls it before it reads the body. The plan settles the trait bound for loading `U` by key.
- The crate does not implement Laravel for Rust's `RequestGuard` and does not use `Authenticate::via`. That middleware answers a failed login with Laravel's own 401 body, and the CLI needs the `unauthenticated` envelope (401, exit 3). `Api::handle` calls `TokenResolver` itself.
- `laravel capabilities:token <user-id> --name=<n> [--caller=cli|http|mcp] [--expires=90d]` (`mcp` from phase 3) draws 32 bytes from the OS CSPRNG, prints the token once, and stores only the hash. Any other `--caller` value is an error. `laravel capabilities:token --revoke <id>` deletes the row.
- `POST /capabilities/auth/token`, `POST /auth/device` and `GET /auth/callback` return a `not_found` envelope telling the user to run `capabilities auth login --token`. This is a Rust unit test, not a shared fixture, because PHP implements these routes.

`capabilities auth login --token` works unchanged: it verifies the token with `GET /capabilities` and reads `meta.caller`.

### HTTP layer

Same split as PHP (`HttpRequestContext` → controller → `HttpResponse`, then `IlluminateHttpBridge`):

- `Api::handle(ApiRequest) -> ApiResponse` holds all routing, auth and envelope logic. It has no Laravel types, and fixture replay targets it.
- A small bridge module converts Laravel for Rust requests to `ApiRequest`, converts `ApiResponse` back, and registers the nine PHP routes under the configured prefix in the `api` group. The approval routes return a `not_found` envelope; approvals are not planned (see Phases).
- Every route requires a token except the three auth stubs. `health` requires a token, matching PHP's default (`health_public = false`).
- `GET /capabilities?include_schemas=1` and `?include=schemas` are supported, as in PHP's `CapabilityController::list`.
- The bridge reads a body as PHP's `IlluminateHttpBridge` does. A body that looks like JSON (a content type that names JSON, or text that opens with `{` or `[`) is decoded; any other body is its form or multipart fields, without files. A body that looks like JSON but does not parse is, on invoke only, `validation_failed` "Malformed JSON body." with the violation `body` / `invalid_json`, after the token check and before the name lookup, as in `CapabilityController::invoke`. The bridge asks the API to authorize the request before it reads the body, then hands the API the parsed body or a malformed-body marker with the resolved token, so the API builds this envelope like any other and the token is resolved once. Only invoke reads the body, and only once the token is known good; the other routes never load it. A body over a limit, or a form the framework cannot read, is then the framework's own answer.

### Config

```rust
#[derive(Debug, Clone, Section)]
pub struct CapabilitiesConfig {
    #[env("CAPABILITIES_PREFIX", default = "capabilities")]
    pub prefix: String,
    #[env("CAPABILITIES_SURFACES", separator = ",", default = vec!["http".to_owned(), "cli".to_owned(), "artisan".to_owned()])]
    pub surfaces: Vec<String>,
    #[env("CAPABILITIES_VALIDATE_OUTPUT", default = true)]
    pub validate_output: bool,
    #[env("CAPABILITIES_IDEMPOTENCY_TTL_HOURS", default = 24)]
    pub idempotency_ttl_hours: u32,
}
```

Boot fails on an unknown surface name. If neither `http` nor `cli` is enabled, the provider registers no capability API routes. The registry's surface check still applies either way. From phase 3 the default is every compiled surface, and the `/mcp` routes follow the `mcp` surface alone: with feature `mcp` on and `mcp` enabled, the provider registers them whatever `http` and `cli` say.

### Console

- `laravel capabilities:list` prints name, effective surfaces, and whether it mutates.
- `laravel capabilities:run <name> --user=<id> --input='<json>'` invokes through the bus with caller `artisan`. It's an ops tool, not the product CLI.
- `laravel capabilities:token` is described under Auth.

### App structure and agent skill

The crate ships `skills/laravel-capabilities/SKILL.md`. The install guide says to copy it into the app's `.agents/skills/` and add one line to the app's `AGENTS.md` Skills list. It tells agents:

- One file per capability in `src/capabilities/`, grouped by domain once there are more than a handful.
- Domain logic goes in `src/actions/`. `run()` calls it.
- Handlers that mutate the same state resolve `CapabilityBus<User>` from the container and call `invoke`, not the action directly, so there is one write path.
- Authorization uses the app's `#[policy]` types from inside `authorize`.

## Testing

The monorepo policy applies to the crate as written: unit tests only, no database, no booted app, at least 95% line coverage. The one exception, which `AGENTS.md` names, is `tests/app.rs`: it boots an in-process `laravel::Application` through `laravel::testing` (no server, network or SQL) to run the provider's `register`/`boot` hooks and its compiled routes, which laravel-rust exposes no other way.

| What | How |
|---|---|
| Pipeline order, early exits, `run` not called on deny | Fake capabilities, in-memory stores, on all three entry points (HTTP, bus, console) |
| Revoked access never replays | Rust-only until the PHP issue lands: succeed with key `k`, switch `authorize` to deny with the token still valid, resend the same request and key. Expect `forbidden`, no stored body, and `run` called once in total |
| Wire contract | Every `contract/wire/v1` case through `Api::handle` with the reference catalog and in-memory stores |
| Error codes | Rust code map equals `error-codes.json` |
| Schema | Emitted reference catalog equals `schemas/rust.json`; every vector in `schema-vectors.json` gets its verdict; violation path mapping including required and extra properties |
| Token resolver and idempotency store logic | The SQL implementations build statements and map rows through a small `Db` trait. Tests use a fake `Db` and assert statements, row mapping, expiry, unknown caller and missing user rejection, insert claim, takeover of an expired completed row, all three lost-claim answers, a `processing` row surviving past its TTL with `run` never reached, stored outcomes, and the prune statement. These lines count toward 95% |
| Token command | CSPRNG length, hash-only storage, caller validation, revoke, against the fake `Db` |
| Laravel bridge | Request and response translation functions tested directly. The route list the bridge produces is asserted as data |

The only coverage exclusion is the thin adapter that implements `Db` on Laravel for Rust's database layer. AGENTS.md today allows exclusions only for "true generated/boilerplate" files that CI allowlists, so phase 2 adds this sentence to its coverage section: "The Rust crate may exclude exactly one file, the adapter that implements its `Db` trait on Laravel for Rust's database layer, listed by path in the CI allowlist; all SQL building and row mapping stays in tested code." RS-014 covers the adapter's behaviour.

Gates added to `.github/workflows/tests.yml` and `scripts/release.sh`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo llvm-cov --fail-under-lines 95` with the allowlist.

AGENTS.md changes: add the fifth package to the table and layout, add the Rust commands and coverage tool, and say that the "no feature tests" rule covers Rust the same way. The requirement IDs below go into `docs/requirements-inventory.md`. Whether `tools/generate_requirement_stubs.py` learns to emit Rust stubs is a plan decision.

## Requirements

| ID | Requirement |
|---|---|
| RS-001 | `contract/wire/v1` exists, every synced copy matches it, and CI fails on drift |
| RS-002 | The PHP core replays every v1 case through the real registry and pipeline and passes |
| RS-003 | The Rust crate replays every v1 case and passes |
| RS-004 | A capability without an `authorize` impl does not compile |
| RS-005 | Boot fails on a duplicate, malformed or reserved capability name, and on an unknown surface in config |
| RS-006 | A missing, unknown, expired or unknown-caller token returns the `unauthenticated` envelope (401, exit 3), never a framework 401 body |
| RS-007 | Invalid input returns `validation_failed` with PHP-format field paths and never calls `run` |
| RS-008 | A forbidden caller or surface never calls `run` and writes no idempotency row, on every entry point |
| RS-009 | Caller comes only from the credential or server code; `X-Capabilities-Caller` never changes it |
| RS-010 | Idempotency: atomic claim after authorize; replay on same hash; `conflict` on different hash or a `processing` row; only an expired completed row is replaced; a `processing` row is never replaced or pruned; key scope is the user |
| RS-011 | Output that fails its schema returns `output_invalid`, is logged, and is stored against the key |
| RS-012 | For both servers' reference catalog snapshots, the Go CLI's local validator passes every `accept` vector |
| RS-013 | `capabilities:token` uses 32 CSPRNG bytes, stores only the hash, prints the token once, and rejects unknown callers |
| RS-014 | The Go CLI's `auth login --token`, `catalog`, `describe` and `run` pass against a sample Rust app on a real database (manual check, recorded in the PR) |
| RS-015 | HTTP, `CapabilityBus::invoke` and `capabilities:run` share one pipeline; with neither `http` nor `cli` enabled, no capability API routes are registered (phase 3's `/mcp` routes follow the `mcp` surface, RS-018) |

## Phases

| Phase | Ships | Depends on |
|---|---|---|
| 1 | `contract/wire/v1` with cases, error codes, schema vectors and `schemas/php.json`; sync tool; PHP replay test; Go decode and schema-vector test. The PHP authorize-before-claim fix is filed separately as #171. No Rust | nothing |
| 2 | Rust crate v1 as above in the monorepo, CI job, skill, install guide | phase 1 |
| 3 | Surfaces `web`, `mcp`, `job`, `agent` (section below), one issue and one minor release each | phase 2 |

Not planned, listed for shape only: approvals with accept/reject, `X-Capabilities-Caller` downgrade, rate limits, scope and tenants, device-code login. Each needs a Rust app that asks for it and its own spec. The split repo and crates.io release shipped in v0.13.1. The `web`, `mcp`, `job` and `agent` surfaces are phase 3 (next section).

Each phase is a separate factory issue. Phase 1 is useful on its own, because it pins the PHP contract and the Go CLI against a file.

## Phase 3: surfaces `web`, `mcp`, `job` and `agent` (2026-12-11)

MyPick (`original-solutions/mypick`, its spec section 19) is the Rust app that asks. It routes every user action through `CapabilityBus` and never narrows `surfaces()`, so each surface added here reaches every MyPick capability after a version bump. Each surface is one factory issue and one minor release.

### Shared rules

- `Surfaces` and `Caller` gain one variant per surface. RS-016, the first phase 3 release, marks `Caller` `#[non_exhaustive]`, so each later variant is additive. That release breaks app code that matches every `Caller` variant, which a 0.x minor release may do. `Surfaces::all()` includes every surface the crate was built with. `CAPABILITIES_SURFACES` keeps its meaning (it can only narrow), and its default becomes every compiled surface.
- `mcp` and `agent` sit behind Cargo features of the same name. `web` and `job` need no new dependency and are always compiled.
- The audit line keeps its fields; `caller` takes the new values. It never contains input.
- A surface that arrives through a bearer token resolves the user with the existing token store. A token works on the one transport its row's `caller` names: an `mcp` token only at `/mcp`, a `cli` or `http` token only on the HTTP API. No header changes the caller.
- PHP has `mcp`, `job` and `agent` with the same names. `web` is Rust-only: PHP web code calls capabilities in process as `http`. The wire contract (`contract/wire/v1`) does not change; the new surfaces add no HTTP API cases.

### `web`

- `Caller::Web`, surface `web`. Only server code passes it: an app's session-authenticated web handler. No token row can say `web`, and `capabilities:token --caller=web` is refused.
- Its purpose is to let `authorize` tell a signed-in browser from a token holder (for example, only a browser may create a token).
- `DomainError::internal(message)` (500, `internal`, retryable) joins `new`, `not_found` and `conflict`, so `run` can report an infrastructure failure (a database error) without it becoming a 422 `domain_error`. The message on the wire is generic; the detail goes only to the log. Like every outcome of `run`, it is stored on the claimed key and replayed, so that key never runs `run` again. `retryable` means a new request with a fresh key may succeed, as with a `processing` conflict; a replay of the same key never does.

### `mcp`

- An MCP server over streamable HTTP at `POST {prefix}/mcp` inside the `api` group, so `mcp` joins the reserved names. It is reserved whether or not the feature is on, so turning the feature on never breaks boot, and that release lists the new reserved name as a breaking change. `GET` and `DELETE` on that path answer 405 (no server-sent-event stream, no sessions), so they never fall through to the describe route. Supported protocol versions: `2025-03-26` and `2025-06-18`. Stateless: every request carries `Authorization: Bearer <token>`, resolved by the token store. A missing, unknown, expired or revoked token, or one whose row's `caller` is not `mcp`, gets HTTP 401 before any JSON-RPC handling. MCP tokens come from `capabilities:token --caller=mcp`.
- Methods: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`. `tools/list` returns every capability whose effective surfaces include `mcp`, with its name, description and input JSON Schema. `tools/call` invokes the bus with `Caller::Mcp`. Its result is the output data as JSON text content plus `structuredContent`; a `Failure` is a tool result with `isError: true` and the error code and message, so the model can read it.
- A mutating tool's input schema gains an optional string `idempotency_key`, which the bus already reads from the input. A client that retries sends the same key; the crate never derives a key from the input, because two identical sends on purpose are legitimate.
- A hand-written JSON-RPC handler for the five methods, with no MCP SDK dependency: the surface is small and stateless, and `rmcp` would bring its own HTTP stack.

### `job`

- `CapabilityJob { capability, user_id, input, idempotency_key }`, a queued job in the app's default queue, dispatched with `CapabilityBus::dispatch(..)`. When it runs it loads the user with the provider's user loader and invokes the bus with `Caller::Job`, so `authorize` runs again at execution time.
- `dispatch` generates an idempotency key when the caller gives none, and the job keeps that key across retries, so a retried job never runs `run` twice. A user who no longer exists fails the job with no retry.
- Laravel for Rust jobs are concrete types, so the job cannot name `CapabilityBus<U>`. The provider registers a type-erased invoker in the container (invoke by capability name and actor id, built from the bus and the `UserLoader`), and the job resolves it. Without `.sql(..)` there is no user loader, and `dispatch` returns `not_configured`.
- A key left `processing` by a crash answers `conflict` (retryable) for ever, so the job stops after its configured attempts instead of retrying that key indefinitely.
- How a `Failure` ends the job: a retryable code (`conflict` on a `processing` key, `internal`) errors the job, so the queue retries it up to its configured attempts. Any other code (`forbidden`, `validation_failed`, `not_found`, `domain_error`, `output_invalid`) fails the job with no retry, so it lands in failed jobs. A `Failure` never completes the job as a success. A stored outcome replays, so a retry helps only a failure that came before the key was claimed (a database error loading the user or claiming the key); an `internal` from `run` replays until the attempts run out.

### `agent`

- `CapabilityBus::tools(user)` returns the tool definitions (name, description, input JSON Schema) of every capability whose effective surfaces include `agent`. Listing does not run `authorize`; a call does. `CapabilityBus::call_tool(user, name, arguments)` invokes with `Caller::Agent`.
- The crate stays free of LLM clients. An app's assistant (or a test) feeds `tools` to its model and passes tool calls back to `call_tool`.

### Requirements

| ID | Requirement |
|---|---|
| RS-016 | `Caller::Web` exists, only server code can pass it, a token row cannot name it, and `capabilities:token --caller=web` is refused; `Caller` is `#[non_exhaustive]`; `DomainError::internal` maps to 500 `internal`, its wire message is generic, the detail goes only to the log, and the outcome is stored on the claimed key |
| RS-017 | `Surfaces::all()` and the `CAPABILITIES_SURFACES` default include every compiled surface; config can still only narrow |
| RS-018 | With feature `mcp`, `POST {prefix}/mcp` answers `initialize`, `ping`, `tools/list` and `tools/call`; a call runs the full pipeline as `Caller::Mcp`; a failure is an `isError` tool result; a missing, unknown, expired or revoked token, or a `cli` or `http` token, is 401; `tools/list` leaves out capabilities whose effective surfaces lack `mcp`, and `tools/call` on one is a `forbidden` `isError` result; an `mcp` token on the HTTP API is `unauthenticated`; `GET` and `DELETE` are 405; the `/mcp` routes are registered whenever feature `mcp` is on and the `mcp` surface is enabled, even with `http` and `cli` off; a capability named `mcp` is `BootError::ReservedName` whether or not the feature is on |
| RS-019 | An MCP `tools/call` with the same `idempotency_key` twice replays the first outcome and runs `run` once |
| RS-020 | `CapabilityBus::dispatch` queues a `CapabilityJob` that re-authorizes as `Caller::Job` when it runs and keeps its idempotency key across retries; a retryable `Failure` retries the job up to its attempts, any other fails it with no retry, and no `Failure` completes it; a user who no longer exists fails the job with no retry; `dispatch` without a user loader (no `.sql(..)`) returns `not_configured` and queues nothing |
| RS-021 | With feature `agent`, `tools` lists only capabilities on the `agent` surface, `call_tool` runs the pipeline as `Caller::Agent`, and `call_tool` on a capability off the `agent` surface returns `forbidden` |

## Risks

- **Both sides are pre-stable.** Laravel for Rust is 0.3 and this family is 0.x. A Laravel for Rust upgrade can break the bridge or the `Db` adapter. Both are kept thin, and the `upgrading-laravel-rust` skill exists for that.
- **Schema differences.** `schemars` and the PHP DTO builder emit different JSON for the same intent. The schema vectors catch a CLI that would reject a valid input, and the fixtures catch behaviour differences. The server is still law.
- **Recorded fixtures freeze PHP quirks.** Subset matching and the one-line reason per case limit this, but each recorded case still needs a human read.
- **The deferred list is most of the PHP complexity.** Approvals with crash recovery are a large share of the core. Don't start them without a Rust app that needs them.

## Carried into the plan

Non-blocking notes from the council's final round, for the implementation plan to settle:

- Give `ref-create` a `format` field (for example `uuid`) with a format-invalid `reject` vector. `format` is the one keyword where the CLI can be stricter than the server, so confirm both servers assert `format` (the Rust `jsonschema` crate may treat it as annotation only under draft 2020-12 unless configured).
- Document the way out for a stuck `processing` key: an operator deletes the row after checking whether the mutation happened. The `conflict` message names the key and says it may be a crashed request. No command in v1.
- "One atomic statement" for the claim may be a statement or a locked transaction. MySQL has no conditional upsert, so the fake-`Db` tests assert the claim for each supported dialect, and the plan names those dialects.
- Repeat in the skill that a handler passes its own `Caller` and never reads `X-Capabilities-Caller`.
- Optional: a shared two-step case replaying a stored `domain_error`.

## Open questions

1. Crate name on crates.io: settled. The crate is published as `laravel-capabilities` (v0.13.1).
