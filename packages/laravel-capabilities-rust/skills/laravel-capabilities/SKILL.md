---
name: laravel-capabilities
description: How to write and call capabilities in a Laravel for Rust app with the laravel-capabilities crate. Use when adding, changing or invoking a capability, when a handler changes state that a capability also changes, or when wiring a capability's authorization.
---

# Laravel Capabilities (Rust)

A capability is one product operation, such as creating an invoice. It is defined once, with an input type, an output type, `authorize` and `run`, and registered on `CapabilitiesServiceProvider`. The HTTP capability API, the Go `capabilities` CLI, `laravel capabilities:run`, queued jobs, an app's own assistant (feature `agent`) and in-process code all reach it through one pipeline: surface check, schema validation, `authorize`, idempotency claim, `run`, output validation.

## Rules

1. **One file per capability in `src/capabilities/`.** Once there are more than a handful, group them by domain (`src/capabilities/invoices/create.rs`, `src/capabilities/invoices/void.rs`). Register each one with `.add(...)` on the provider in `src/app.rs`; there is no auto-discovery.
2. **Domain logic goes in `src/actions/`, and `run()` calls it.** A capability's `run` maps its input to an action call and the action's result to its output. It holds no business rules of its own.
3. **One write path.** A handler that changes the same state as a capability resolves `CapabilityBus<User>` from the container and calls `invoke`. It does not call the action directly. Calling the action would skip authorization, validation and idempotency, and leave two ways to make the same change.
4. **Authorization uses the app's `#[policy]` types, from inside `authorize`.** Do not check permissions in the handler before invoking, and do not re-check them in `run`. `authorize` has no default, so a capability without one does not compile.
5. **A handler passes its own `Caller` and never reads `X-Capabilities-Caller`.** The caller comes from the token or from server code: `Caller::Web` from a session-authenticated web handler, `Caller::Artisan` from a command, `Caller::Job` from a queued `CapabilityJob`. No token can carry `web` or `job`, so `authorize` can tell a signed-in browser from a token holder with `cx.caller() == Caller::Web`. `Caller` is `#[non_exhaustive]`: a `match` on it needs a wildcard arm. Never build a `Caller` from a request header, a query parameter or a body field. A client's claim must never choose its own caller.

## Writing a capability

```rust
// src/capabilities/invoices/create.rs
use laravel_capabilities::prelude::*;

use crate::actions;
use crate::models::User;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[schemars(range(min = 1))]
    pub customer_id: i64,
    #[schemars(range(min = 1))]
    pub amount_cents: i64,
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
        Surfaces::WEB | Surfaces::HTTP | Surfaces::CLI
    }

    async fn authorize(&self, cx: &Invocation<User>, input: &Input) -> Decision {
        // Ask the app's #[policy] type; a bool converts into a Decision.
        actions::invoices::can_create(cx.user(), input.customer_id).await.into()
    }

    async fn run(&self, cx: &Invocation<User>, input: Input) -> Result<Output, DomainError> {
        let invoice = actions::invoices::create(cx.user(), input.customer_id, input.amount_cents).await?;
        Ok(Output { invoice_id: invoice.id })
    }
}
```

- `NAME` matches `[a-z0-9][a-z0-9-]*`. `health`, `auth`, `approvals` and `mcp` are reserved, `mcp` with or without the `mcp` feature. Boot fails on a duplicate or bad name.
- `surfaces()` defaults to every surface (`web`, `http`, `cli`, `artisan`, `job`, plus `mcp` and `agent` with their features). The app's `CAPABILITIES_SURFACES` can only narrow it. With `mcp` on, the capability is an MCP tool at `POST {prefix}/mcp`, called as `Caller::Mcp` by a token whose caller is `mcp`; leave `Surfaces::MCP` out of `surfaces()` to keep it off MCP. Boot warns about each capability, read-only or not and listed or not, that is on MCP only because it keeps the default.
- With `agent` on, `bus.tools(user)` lists the capability as a `ToolDefinition` (`name`, `description`, `input_schema`, the Anthropic Messages API `tools` shape) for the app's own assistant, and `bus.call_tool(user, name, arguments)` runs it as `Caller::Agent`; for a mutating tool use `bus.call_tool_with_key(user, name, arguments, Some(tool_use_id))`, so a replayed tool call runs once. Boot warns about each capability, listed or not, that is on `agent` only because it keeps the default: `call_tool` runs a capability `tools` leaves out. Listing does not authorize; the call does. Leave `Surfaces::AGENT` out of `surfaces()` to keep it from the assistant. The crate has no LLM client: the app brings its own.
- `mutates()` defaults to `true`. Return `false` from a read-only capability; it then takes no idempotency key.
- `run` returns `DomainError::new` (422), `DomainError::not_found` or `DomainError::conflict` for a domain refusal, and `DomainError::internal` (500, retryable) for an infrastructure failure such as a database error. Map such a failure to `internal`, never to `DomainError::new`. Its message goes only to the log; the caller gets a generic one. The outcome is stored on the idempotency key, so only a fresh key runs it again, and a keyed caller's message says so and says to check first: the failure may have come after a write. Any other failure is the pipeline's job, not `run`'s.

## Invoking from a handler

```rust
use std::sync::Arc;

use laravel::container::Inject;
use laravel_capabilities::{Caller, CapabilityBus};

use crate::capabilities::invoices::{CreateInvoice, Input};

async fn store(bus: Inject<CapabilityBus<User>>, user: Arc<User>, input: Input) -> laravel::Result<String> {
    // A session-authenticated web handler, so the caller is Web: never read X-Capabilities-Caller.
    let invoked = bus
        .invoke::<CreateInvoice>(user, Caller::Web, &input, None)
        .await
        .map_err(|failure| laravel::Error::msg(failure.to_string()))?;
    Ok(invoked.data.to_string())
}
```

The bus serializes the typed input and runs the same schema validation, `authorize` and idempotency as HTTP. Pass an idempotency key as the last argument when a retry of the same request must not run twice.

## Queuing a call

To run a capability later, dispatch it instead of writing your own job that calls the action:

```rust
let key = bus
    .dispatch("create-invoice", &user, serde_json::to_value(&input)?, None)
    .await
    .map_err(|error| laravel::Error::msg(error.to_string()))?;
```

- `dispatch` checks only the name and the key. The job runs the whole pipeline as `Caller::Job` when it runs, `authorize` included, so a capability you dispatch needs `job` in its `surfaces()` and an `authorize` that lets `Caller::Job` through. The example above leaves `job` out, so add `Surfaces::JOB` before you dispatch it.
- A mutating capability gets a new idempotency key when you pass none (as an argument or as an `idempotency_key` field of the input), and every retry of the job reuses it, so a retry never runs `run` twice. Keep the returned key if you need to find the call later.
- When the queue refuses the job, the `DispatchError` carries the key in `idempotency_key`. Dispatch again with that key, not a new one.
- The job stores the user's `actor_id` and loads them by it with the provider's `UserLoader`, so the loader must find users by `actor_id`; otherwise the job fails with `JobError::UserMismatch`.
- Any other retryable failure, or a user loader error, retries with the same key after 10 seconds, then after a minute; a third failure fails the job and logs `capability job failed`.
- An `internal` failure from a mutating `run` is stored under the key, so the job fails at once instead of retrying (`JobError::Stored`). Check what it did, then dispatch again with a new key.
- It needs `.sql(..)` on the provider; without it, `dispatch` answers `not_configured`.

## Checking

- `laravel capabilities:list` prints each capability with its effective surfaces and whether it mutates.
- `laravel capabilities:run create-invoice --user=1 --input='{"customer_id":1,"amount_cents":500}'` invokes it as `artisan` through the bus, so it reaches only a capability whose surfaces include `artisan`. The example above leaves `artisan` out, so this check answers `forbidden` (exit 3) for it. Check it over HTTP or with the Go CLI's `capabilities run` instead, and don't widen its surfaces to make this command pass.
