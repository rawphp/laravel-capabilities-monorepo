# Changelog

All notable changes to `rawphp/capabilities-cli` (Go binary `capabilities`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
with **0.x pre-stable** expectations (breaking changes allowed without a major bump while major is 0).

Monorepo packaging policy:  
https://github.com/rawphp/laravel-capabilities-monorepo/blob/main/docs/versioning.md

## [Unreleased]

## [0.14.0] - 2026-12-14

### Added

- **Verb help shows each input field's description.** `capabilities <domain> <verb> --help`
  has a DESCRIPTION column after FLAG with the schema property's `description` (`-` when it
  has none), wrapped under the column and never cut. `--help --json` field rows carry it as
  `description`, omitted when the property has none.

### Changed

- **Human help wraps long descriptions.** `capabilities <domain> --help` wraps a long verb
  description under its column, and verb help prints the title line alone with the
  description as its own wrapped paragraph. Lines fit the terminal's width (at least 60
  columns), or 100 columns when stdout is not a terminal. VERB and NAME in domain help widen
  to their longest value; when that leaves the description fewer than 24 columns, each
  description goes on its own lines under its row. When the VERB and NAME columns are
  themselves wider than the line, verb and name sit one space apart, and a pair still too
  wide puts the name on its own line, indented four spaces. Only a verb longer than the
  line less 2 columns, a name longer than the line less 4, or a description word longer than
  the room left for the description runs past it. The INPUT table's DESCRIPTION column
  wraps to the same width but keeps at least 24 columns, running past a narrow line.
  `--json` help is unchanged.
- **`run --retry-last --idempotency-key=KEY` sends the last input under `KEY`.** Before, the
  stored key won over the one passed. `--retry-last` alone still reuses the last key.
- **`run` offers a new key after a retryable server failure.** When the server answers HTTP 500
  with a retryable `internal` envelope, the CLI says on stderr that `--retry-last` alone reuses
  the key and prints a new key to pass with `--idempotency-key`. It never switches keys by
  itself: a server error does not prove the operation did not happen, and a server that stored
  the failure replays it for the old key.
- **`describe --json` prints `idempotent` as the capability declares it.** Before, the key
  appeared only when `true`. Now it also appears as `false` and as the strings `"required"`,
  `"optional"` and `"none"`. It is the idempotency-key policy of a mutating capability
  (`"none"` or `false`: keys ignored; when `readOnly` is true the server ignores keys
  whatever `idempotent` says), so a script that tests the key's presence or truthiness now reads `"none"` as
  keyed: compare the value instead. The schema cache key
  moves to `v3`, so entries an earlier CLI cached are fetched again on first use.

### Fixed

- **The CLI reads a describe answer whose `idempotent` is a string.** A host that declares
  `idempotent: 'optional'`, `'required'` or `'none'` sends the string, and `describe`,
  `<domain> <verb> --help` and `<domain> <verb> --flag=value` failed with `cannot unmarshal
  string into Go struct field CacheEntry.idempotent of type bool`. The schema cache now keeps
  the value as the server sent it.

## [0.13.1] - 2026-12-11

No changes.

## [0.13.0] - 2026-12-11

No changes.

## [0.12.0] - 2026-11-11

No changes.

## [0.11.0] - 2026-11-04

No changes.

## [0.10.0] - 2026-10-18

No changes.

## [0.9.0] - 2026-10-17

No changes.

## [0.8.0] - 2026-10-17

No changes.

## [0.7.0] - 2026-10-01

### Fixed

- **Integers above 2^53 keep their exact digits.** `--input` JSON and number flags no
  longer pass through `float64` before the POST.
- **Number flags accept Go float spellings.** `--price=.5`, `+1`, `1.` and `007` send
  their float value. `NaN` and `Inf` fail with `ErrInvalidScalar` instead of a JSON
  encode error.
- **Help text** says the token is stored in a mode 0600 file under
  `~/.config/capabilities`, not the keychain.

## [0.6.1] - 2026-09-30

No changes.

## [0.6.0] - 2026-09-30

### Breaking (0.x)

- **Profile names must be filesystem-safe** — `--profile` accepts letters,
  digits, `-` and `_` only. Other names (e.g. `prod.eu`) used to be rewritten
  to `prod_eu`, so they read, overwrote, or logged out another profile's token.
  They are now rejected with an error that suggests the safe name; `auth logout`
  exits 2 instead of claiming success. Rename by passing the suggested name.

### Added

- **`auth login --token` warns on a non-`cli` caller** — the verification
  `GET /capabilities` already returns the server-derived `meta.caller`. When it
  is not `cli` (the PAT lacks the `capabilities:cli` ability), login still
  stores the token but prints one stderr warning naming the caller, and
  `--json` adds `data.caller`. Servers that omit `meta.caller` are unaffected.
- **API version preflight on `run`** — before the invoke POST, `run` reads
  `data.api_version` from `GET /capabilities/health` and refuses (exit 1, no
  POST) when the server speaks a different capability API version, with an
  upgrade hint (`capabilities self-update`, or upgrade the server package).
  An unknown version (older server, gated health, transport error) does not
  block the run; unhealthy surfaces are ignored.
- **Signed self-update** — release builds pin an ed25519 public key
  (`selfupdate.ReleasePublicKey` via ldflags) and `self-update` then requires a valid
  `checksums.txt.sig` over `checksums.txt` (fail closed when missing/invalid). The release
  workflow signs checksums when `CAPABILITIES_RELEASE_SIGNING_KEY` is set; without it, releases
  and dev builds stay checksum-only. See `docs/release-signing.md`.
- **`error.retry_after` on rate-limited runs** — a 429 `Retry-After` header (seconds or HTTP-date)
  is surfaced as `error.retry_after` (whole seconds) in the stdout envelope, with a
  `(retry after Ns)` stderr hint. A non-envelope 429 body with `Retry-After` is replaced by a
  D-018 `rate_limited` envelope. Exit code stays **6**.

### Changed (0.x agent/script contract)

- **`int|float` inputs are flags** — a property exported as `["integer","number"]` (PHP `int|float`,
  optionally nullable) now takes `--flag 0.1` as a `number` instead of being json-only. Locked by D-020
  snapshot fixtures under `internal/flagschema/testdata/snapshots/`.
- **`auth login` failures** — server errors exit with their D-018 CLI exit (e.g. rejected
  credentials → **3**, was always **1**). New `auth login --json` writes the D-018 envelope
  on stdout (success data or `{ok:false,error:{code,message,…}}`); never includes tokens.

### Fixed

- **`describe` keeps `description`, `readOnly` and `idempotent`** — the server
  sends them on describe, but the CLI's schema cache dropped them, so
  `describe --json`, `run <name> --help` and `<domain> <verb> --help` showed no
  description and no retry-safety flags. They are now kept, cached, printed by
  `describe --json`, and the description appears in capability help. The schema
  cache key is versioned, so entries cached by an older CLI are ignored and the
  first `describe` after upgrading refetches them; no action needed.
- **HTTP redirects are never followed** — against a `--base-url` that 301s
  (e.g. `http://` to an HTTPS-only host), Go replayed the `run` POST as a GET,
  which hit the describe route and returned an ok envelope: the CLI exited
  **0** without running the capability, and `auth login --token` stored the
  redirecting URL. Any 3xx from the capability API is now an `internal` error
  (exit **1**) naming the redirect target; login stores nothing.
- **Device-code and OAuth login reject an unsafe `--profile` up front** — only
  `--token` login checked the name before calling the server, so device login
  with `--profile='my prod'` ran the whole browser approval, then failed and
  left the issued token live on the server. All login modes now fail before
  any request.
- **`auth login` no longer claims to prefetch schemas** — the post-login
  "prefetch" re-listed the catalog (a second `GET /capabilities` after token
  login) and cached nothing, since the list carries no schemas. It is removed
  along with the doc claim; a new credential already starts with an empty
  schema cache (keyed by base URL + token).
- **Capability help advertises the flags invoke accepts** — help derived flag
  names and pass modes with its own rules, so it showed `--amount-cents` for a
  camelCase `amountCents` property (invoke only accepts `--amountCents`) and
  offered flags for `oneOf` properties and colliding names that invoke rejects
  as json-only. Help now reads both from the same flag model as invoke. Docs
  examples also used `--customer_id`; the flag is `--customer-id`.
- **`run --retry-last` with no input replays the last body** — when no
  `--input`, `--input-file`, or schema flag is given, the CLI resends the
  persisted input with the persisted `Idempotency-Key`, so the server replays
  the stored outcome instead of rejecting a mismatched body (409). Explicit
  input still wins.

- **Device-code login polls for the token** — `auth login --base-url=URL`
  used to require `access_token` in the `POST /capabilities/auth/device`
  response, so it failed against any issuer that returns the RFC 8628 start
  shape. It now prints `user_code` + `verification_uri` to stderr and polls
  `POST /capabilities/auth/token` (`grant_type=urn:ietf:params:oauth:grant-type:device_code`)
  every `interval` seconds (at least 10, to stay under the default auth-route
  throttle) until a token arrives. Pending polls return `data.status` (or
  `data.error`) `authorization_pending` / `slow_down` (+5s); an HTTP 429 backs
  off by 5s or `Retry-After`, whichever is longer; `access_denied`,
  `expired_token`, or passing `expires_in` exit **3**.
  Nothing is written to the profile until a token is issued.
- **Exit codes follow the server's `error.cli_exit`** — the CLI knew only the
  original ten D-018 codes and exited **1** (internal) for the rest, so a sunset
  capability (`gone`), an expired approval (`expired`), a profile refusal
  (`capability_not_in_profile`) or an unbound auth issuer (`not_configured`)
  looked retryable. When the envelope carries `cli_exit` 1–6 the CLI exits with
  it; the local table is the fallback. A non-envelope HTTP 410 maps to `gone`
  (exit **5**).
- **`--base-url` applies to domain/verb resolution** — `capabilities
  --base-url=B <domain> <verb>` built its domain/verb index from the profile's
  stored host and then invoked the resolved name on `B` (sending the token to
  both). The catalog lookup now uses `B` as well.
- **Stale cached schemas no longer reject valid input** — cached describe
  schemas never expired, so after a server schema change `run` and domain/verb
  commands failed locally (exit **2**, `unknown flag`, missing required field)
  on input the server accepts. A local rejection from a cached schema now
  refetches the live schema once and re-checks; a server `validation_failed`
  after a local pass drops the cached entry. `run` also describes once instead
  of twice per invoke.
- **`auth login --token` verifies the token first** — it used to store any
  token without contacting the server, so a mistyped or revoked PAT (or a
  wrong `--base-url`) printed `logged in`, exited 0, and overwrote a working
  profile. It now makes one authenticated `GET /capabilities`; a rejection
  exits with the server's code (`unauthenticated` → **3**), and a non-envelope
  response (e.g. a marketing page) exits **1**. The profile is only written
  after the server accepts the token.
- **Error envelope on stdout for every structured failure** — `approvals
  accept|reject`, `catalog`, and the domain/verb catalog lookup wrote only a
  stderr line on failure, dropping the server's `approval_id`, `violations`
  and `request_id`. They now print the server's D-018 envelope on stdout like
  `run` and `describe`. A non-envelope error body (e.g. an HTML proxy page) is
  replaced by a built envelope instead of being dumped on stdout.
- **`self-update` is a reserved domain** — a capability with
  `cli.domain = "self-update"` was mapped for synthesis but could never run
  (the meta-command wins). It is now reported as `reserved_domain`, matching
  the server, which rejects that domain at definition time.

### Security

- **Capability names and approval ids must be one URL path segment** — `run`,
  `describe`, `run <name> --help`, domain/verb dispatch and `approvals
  accept|reject` now refuse a name or id that is empty, `.` or `..`, or holds
  `/`, `\`, `%`, `?`, `#`, whitespace or control characters. They exit 2 with a
  `validation_failed` envelope and make no HTTP call. Before, the value was
  joined into the path unchecked, so `run approvals/<id>/accept` reached the
  approval accept route and bypassed a harness that allows `run` but not
  `approvals`. The API client applies the same check to every path it builds.
  Dotted and kebab names (`billing.create-invoice`) are unaffected.

### Documentation


- `docs/authentication.md` states the base-URL rule: the CLI appends
  `/capabilities/…`, so the server's `surfaces.http.prefix` must end in
  `capabilities` and `--base-url` is everything before it.
- `docs/authentication.md` states that CLI tokens must carry the ability mapped
  to `cli` (default `capabilities:cli`, with the Sanctum one-liner); without
  it the server treats the CLI as an `http` caller and `cli`-only capabilities
  silently vanish from `catalog`. The user guide troubleshooting table links it.

## [0.5.0] - 2026-08-07

Cumulative: entries shipped in tags `v0.1.0` through `v0.5.0`. Those tags did not get
per-tag sections; this file's git history shows the tag each entry first shipped in.

### Breaking (0.x)

- **CLI MCP stdio removed** — the `capabilities mcp` subcommand and
  `internal/mcpstdio` bridge are gone. Bare `mcp` is not a runnable command
  (non-zero exit / unknown path). Product MCP lives on the **server**
  (`laravel/mcp` adapter / HTTP capability API). This Go binary remains an
  **HTTP-only** client: `auth` · `catalog` · `describe` · `run` · domain/verb ·
  `approvals`. The token **`mcp` stays reserved forever** and cannot be a
  synthesis domain. Use server product MCP or the HTTP CLI (`catalog` /
  `run` / `--json`) instead of `capabilities mcp`.

### Added

- **`capabilities self-update`** — install the latest GitHub Release of this binary in place
  (`rawphp/capabilities-cli`; darwin/linux only). Verifies `checksums.txt` (fail closed),
  already-up-to-date exits **0**, unwritable path fails closed with `install.sh` /
  `CAPABILITIES_INSTALL_DIR` guidance. No auth; does not touch session stores. Documented in
  package README and `docs/user-guide.md` (when to use vs `scripts/install.sh`).
- **`auth status --json`** — D-018 envelope with `profile`, `base_url`, `logged_in` (never the token).
- **`auth list` / `auth profiles`** — list stored profiles (name, base_url, logged_in; never tokens); `--json` envelope.
- **`catalog --include-schemas`** — list/JSON with `input_schema` / `output_schema` in one round-trip for agents.
- **`run <name> --help`** — schema-first capability help (fields + pass mode), same idea as domain/verb `--help`.
- **Leading global flags** — `--profile`, `--base-url`, and presentation flags (`--json`, `--human`,
  `--flat`, `--include-schemas`, `--no-cache`, `--refresh`) may appear before the subcommand
  (e.g. `capabilities --profile=P --json catalog`).
- **Typo hints** on unknown domain/command (e.g. `catalg` → `did you mean: catalog`).

### Changed (0.x agent/script contract)

- **Unauthenticated domain/unknown argv** — exit **3** with `not authenticated` (was exit **5**
  “unknown domain”, which hid the need to login). Authenticated unknown domain remains exit **5**.
- **Domain catalog load uses active `--profile`** (no longer always loads with `default`).
- **Root command exit code** — bare `capabilities` (no subcommand) prints usage and
  exits **0** (was exit **2** / `validation_failed`). Update scripts that treated a
  bare invoke as failure. **Help/usage paths are success.**
- **`approvals` without action** — prints usage and exits **0** (was exit **2**); does
  **not** require auth. **`approvals accept|reject` without `<id>`** — clear error exit
  **2** (no silent full help).
- **HTTP / machine error envelopes** — structured errors use D-018 **wire keys**
  (`code`, `message`, `violations`, `http_status`, `cli_exit`, `approval_id`,
  `retryable`, `request_id`) — not Go field names. Raw HTTP body is **not**
  embedded as the primary message. Agents must parse snake_case keys only.
- **`run --human` stderr** — short one-line summary (e.g. `ok get_today_meals date=…`).
  **Breaking for anyone parsing `--human` stderr for full `data=` JSON** — machine path
  remains stdout envelope only; do not parse human stderr.
- **`describe` not-found** — machine error envelope on **stdout** (parity with domain
  not_found) plus short stderr line.
- **`auth login|logout|status --help`** — help wins before flag requirements or logout side effects (was requiring `--base-url` / logging out).
- **Local validation stderr** — includes field summary, e.g. `local schema validation failed (date: is required)`.
- **Local `ValidateLocal` string formats** — portable JSON Schema `format` checks
  run fail-closed **before network** (exit **2**): `date`, `date-time`/`datetime`,
  `time`, `email`, `uri`/`url`, `uuid`. Field-level stderr messages (e.g.
  `invalid date format (expected YYYY-MM-DD)`). Local validation is type, required,
  structure, **and** this format subset — not type/required only. Unknown formats
  are not enforced locally. The subset may false-reject values the server would
  accept; the server still re-validates (D-004).
- **HTTP error messages** — non-JSON/HTML API error bodies are summarized in the
  user-facing message instead of dumping full HTML (raw body still available on the
  structured error).
- **Login profile safety** — failed device/browser login no longer overwrites an
  existing profile `base_url`; empty-token PAT login no longer writes `base_url` before
  reject.
- **Internal split** — CLI command handlers moved from monolithic `cmd/capabilities/cli.go`
  into focused files (`cmd_auth.go`, `cmd_catalog.go`, `cmd_domain.go`, `cmd_run.go`,
  `cmd_approvals.go`).

### Added (docs / install / release path)

- Complete user documentation set: `docs/README.md` index, expanded
  `docs/user-guide.md`, `docs/authentication.md` (multi-project **profiles**),
  `docs/agents.md` (envelopes, exit codes, HTTP-only agent loop). README links Install + docs.
- User-global install: `scripts/install.sh` + README / user-guide one-liner
  (`curl … | bash`) installs the latest (or `VERSION=`) GitHub Release binary into
  `~/.local/bin` (override with `CAPABILITIES_INSTALL_DIR`); no sudo.
- Downloadable Go product CLI: auth, catalog, local JSON Schema validation (UX only),
  invoke via the server’s single HTTP capability API (D-016 / D-009). **HTTP-only** —
  no MCP stdio bridge (removed; product MCP is server `laravel/mcp`).
- No embedded domain logic; server re-validates and derives `caller: cli` from credentials.
- Package-root `.goreleaser.yml` (GoReleaser v2): multi-arch `capabilities` binary
  (darwin/linux/windows × amd64/arm64), `-X main.Version={{.Version}}` (strip `v` from
  tag), `checksums.txt`; secret-gated platform signing via `scripts/sign-binary.sh`.
- Secret-gated macOS codesign/notarization + Windows Authenticode scaffold
  (workflow conditions + soft-skip hooks). See `docs/release-signing.md`. When secrets
  are absent, releases still publish unsigned multi-arch assets + checksums.
- **Release automation path:** monorepo git tag `v*` → package split/mirror → child-repo
  GitHub Release on `rawphp/capabilities-cli` (`.github/workflows/release.yml` + GoReleaser).
  Install/download pointer and residual wording updated in package README, `docs/build-matrix.md`,
  and user guide.
- Maintainer path map: `docs/release-path.md` (entry monorepo `v*` tag → terminal GitHub
  Release; package-owned only — no PHP-remote release jobs).

### Notes

- **Not a Packagist package** (Go module). Preferred consumer install is a **GitHub Release**
  binary from the mirrored package remote; source build and ad-hoc cross-compile remain
  documented (`dist/` matrix + ldflags).
- Module path: `github.com/rawphp/capabilities-cli` (see `go.mod`).
- Version marker is the monorepo git tag pattern `v0.Y.Z` (mirrored to this package remote);
  release builds inject the tag-without-`v` via ldflags (see `docs/build-matrix.md`).
- This package tree is mirrored from the monorepo to `github.com/rawphp/capabilities-cli` on push.
- Platform **signing** still depends on secrets configured on the child repo; without them
  releases publish unsigned multi-arch assets (not a hard release failure).

## [0.x] — pre-stable

Pre-1.0 development line. CLI flags and wire assumptions may change without a major bump while on 0.x.
This banner is **not** a substitute for a concrete dated `## [0.x.y]` section at first tag.
Tags without their own section recorded no entries for this package.

[Unreleased]: https://github.com/rawphp/capabilities-cli
[0.x]: https://github.com/rawphp/capabilities-cli
