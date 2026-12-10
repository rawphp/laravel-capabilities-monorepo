# Wire contract v1

The shared, versioned HTTP wire contract of the capability API (`RouteTable::API_VERSION` = 1).
Every server that speaks the API is held to these files, and every client is checked against
them. The PHP core (`rawphp/laravel-capabilities`) recorded them, the Rust crate
(`laravel-capabilities`, in `packages/laravel-capabilities-rust/`) replays them, and the Go CLI
(`rawphp/capabilities-cli`) decodes them.

The editable copy lives at the monorepo root, in `contract/wire/v1/`. Each consumer package
keeps a synced copy so it stays self-contained after the package split:

| Consumer | Copy |
|---|---|
| PHP core | `packages/laravel-capabilities/tests/Fixtures/wire/v1/` |
| Go CLI | `packages/capabilities-cli/internal/api/testdata/wire/v1/` |
| Rust crate | `packages/laravel-capabilities-rust/tests/fixtures/wire/v1/` |

Edit only the root copy, then run `python3 tools/sync_wire_fixtures.py`. CI runs
`python3 tools/sync_wire_fixtures.py --check` and fails when any copy differs.

## Files

```text
contract/wire/v1/
  README.md              # this file: case shape, matcher rules, how to add a case
  error-codes.json       # code -> default http_status, cli_exit, retryable (from ErrorCodeMap.php)
  reference-catalog.md   # the reference capabilities every implementation defines for replay
  schema-vectors.json    # inputs per reference capability, each marked accept or reject
  schemas/php.json       # the reference catalog schemas PHP emits
  schemas/rust.json      # the reference catalog schemas the Rust crate emits
  cases/*.json           # one file per case
```

`error-codes.json` is test data, not a runtime file. It holds each code's **default** status,
exit and `retryable`. Each server keeps its own map in code and has a unit test asserting its
defaults equal the file, code for code (PHP: `ErrorCodeMap`). The Go CLI names only some codes
in its own exit and status tables; its test checks those against the file and checks that
every other code in the file maps through the server's `cli_exit` in the envelope. Two
overrides live outside the file: an in-flight `conflict` is `retryable: true`, and
`DomainError` may raise `domain_error` from 422 to 409. Cases pin an override only where they
cover it.

## Case shape

A case is one or more steps sharing state (stores, tokens, run counters). A case file is named
after its case: `cases/<name>.json`.

```json
{
  "name": "invoke-idempotent-replay",
  "reason": "The same key and body replays the stored result with the count unchanged.",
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
  ],
  "runs": { "ref-create": 1 }
}
```

| Field | Meaning |
|---|---|
| `name` | The case name; equals the file name without `.json` |
| `reason` | One line: why this behaviour is frozen. Recording freezes behaviour, so every case has one |
| `given.tokens` | Named credentials. Each is a `user` id and the `caller` its token derives (`cli` or `http`). Each named token is its own credential, so two tokens may share a user. A request whose `token` is not listed here, or that has no `token`, carries an unknown credential |
| `steps[].before.deny_authorize` | Optional. Capability names whose own `authorize` denies from this step on, while every token stays valid |
| `steps[].request` | `method`, `path` (with any query string, under the `/capabilities` prefix), `token`, `headers`, `body` |
| `steps[].request.same_as_step` | Repeat an earlier step's request (0-based index). Any other field given next to it replaces that field |
| `steps[].expect.status` | The HTTP status |
| `steps[].expect.body` | The response body, matched by the rules below |
| `runs` | Optional. How many times each reference capability's `run` was called over the whole case. A capability not listed is not checked |

`{{key:NAME}}` anywhere in a request is a value generated once per case and reused by every
step that names it, so a case never depends on a fixed idempotency key.

## Matcher rules

- Objects in `expect.body` are **subsets**. Every key listed must match; keys not listed are
  ignored. Recording never copies fields the contract doesn't promise (`meta.stages`, etags,
  the full health report).
- `data.capabilities` is matched as the **exact set** of `name` values in the case: an extra or
  a missing name fails. Each listed row is then matched as a subset of the actual row with the
  same `name`. `violations` compare as a set keyed on `field`, each listed row a subset of the
  actual row with the same `field`. Every other array matches element for element.
- Fields a case should pin: HTTP status, `ok`, `error.code`, `error.http_status`,
  `error.cli_exit`, `error.retryable`, `violations[].field`, `meta.caller`, `meta.capability`,
  `meta.idempotent_replay`, `data.api_version`, `data.capabilities[].name`, and `data` on
  success.
- `{{string}}` matches any non-empty string; `message` always uses it. `meta.request_id` is
  null unless the client sends a request id, so cases leave it out.
  `{{schema}}` matches any JSON object. Schema content is tested by the schema vectors below,
  not by cases.
- `violations[].field` uses the PHP format (dot path, `lines.0.amount`). For a missing required
  property or a disallowed extra property, the field is that property's own path, not its
  parent's.

## Schema vectors

The Go CLI validates input locally with its own code and checks only a subset of JSON Schema.
The property that matters is: **the CLI never rejects an input the server would accept.**

- `schema-vectors.json` holds inputs for each reference capability, keyed by capability, each
  under `accept` or `reject` with a `name` and an `input`.
- `schemas/php.json` holds the `input_schema` and `output_schema` PHP emits for each reference
  capability. The PHP unit test asserts the emitted catalog equals this snapshot, and that PHP's
  own validation gives every vector its marked verdict.
- `schemas/rust.json` is the same snapshot for the Rust crate, which keeps the `schemars`
  output as it is. Its `schemas` test asserts the emitted catalog equals the file and that every
  vector gets its marked verdict. Regenerate it with
  `WRITE_RUST_SCHEMAS=$PWD/contract/wire/v1/schemas/rust.json cargo test --manifest-path packages/laravel-capabilities-rust/Cargo.toml --test schemas`,
  then run the sync tool and the test again. The first run fails with "the emitted catalog
  differs": it writes the root file but compares against the package copy, which only the sync
  tool updates.
- The Go unit test runs the CLI's local validator over `schemas/php.json` and over
  `schemas/rust.json`. Every `accept` vector
  must pass locally. A `reject` vector may pass locally, since the server catches it, and the
  test logs which ones the CLI catches.

## Adding a case

1. Write `cases/<name>.json` in the shape above, with a one-line `reason`. Use only the
   reference capabilities in `reference-catalog.md`. Leave `expect` empty (`{}`) for now.
2. Run `python3 tools/sync_wire_fixtures.py`, then record the case from the PHP core. From the
   monorepo root, this prints every step's actual status and body:

   ```bash
   php -r 'require "packages/laravel-capabilities/tests/Pest.php";
     echo Rawphp\Capabilities\Tests\Fixtures\WireContract\WireReplay::recordCase($argv[1]), "\n";' <name>
   ```

3. Trim the recorded responses into each step's `expect` by the matcher rules above. Never copy
   `meta.stages`, `meta.request_id` (null unless the client sent one), etags, `derived_caller`
   or the full health report. Use `{{string}}` for `message` and `{{schema}}` for schemas.
4. Read the recorded case by hand before it lands. A recorded case freezes behaviour.
5. Run `python3 tools/sync_wire_fixtures.py` again, then the PHP, Go and Rust suites (Rust:
   `cargo test` in `packages/laravel-capabilities-rust`). All three pick up every file in
   `cases/`; no test keeps a list to edit.

A breaking change to a pinned field bumps `RouteTable::API_VERSION` and creates
`contract/wire/v2/`. The Go CLI's `APIVersion` follows.
