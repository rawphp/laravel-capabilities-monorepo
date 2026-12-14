# Product CLI: `capabilities` (Go)

> Package: **`rawphp/capabilities-cli`** · Binary: **`capabilities`** · Language: Go 1.24+  
> Status: **0.x pre-stable** · Repo: [github.com/rawphp/capabilities-cli](https://github.com/rawphp/capabilities-cli)

Downloadable client for **humans and local agents**. Authenticates to a Laravel
deployment, lists the capability catalog, validates input locally, and invokes
capabilities over the app’s **same** HTTP API. Product MCP is server-side
(`laravel/mcp`); this CLI does **not** speak MCP stdio.

**No domain `run()` on the laptop.** The server always re-validates and authorizes.

Docs index: [docs/README.md](README.md) · Deep dives: [authentication.md](authentication.md) · [agents.md](agents.md)

---

## Table of contents

1. [What this is (and is not)](#what-this-is-and-is-not)
2. [Installation](#installation)
3. [Quick start](#quick-start)
4. [Principles](#principles)
5. [Configuration & storage](#configuration--storage)
6. [Authentication](#authentication)
7. [Multiple projects (profiles)](#multiple-projects-profiles)
8. [Commands](#commands)
9. [Discovery (catalog & domain/verb)](#discovery-catalog--domainverb)
10. [Invoking capabilities](#invoking-capabilities)
11. [Agents](#agents)
12. [Exit codes](#exit-codes)
13. [Troubleshooting](#troubleshooting)
14. [Security](#security)
15. [Related](#related)

---

## What this is (and is not)

| This CLI **is** | This CLI is **not** |
|-----------------|---------------------|
| An HTTP client for the capability API | Artisan / `php artisan` |
| A local UX layer (schema validate, help, catalog) | A place to put domain business logic |
| Multi-profile (many deployments per laptop) | One login shared blindly across products |
| A single static Go binary | A Node/PHP dependency on the user machine |

Capability **names, domains, and verbs** come from **your** server’s catalog.
Examples in this guide use placeholders like `<name>` and `<domain> <verb>`.

---

## Installation

### User-global (recommended)

Installs into `~/.local/bin` (no sudo):

```bash
curl -fsSL https://raw.githubusercontent.com/rawphp/capabilities-cli/main/scripts/install.sh | bash
export PATH="$HOME/.local/bin:$PATH"   # if needed
capabilities version
```

Pin version or install directory:

```bash
curl -fsSL https://raw.githubusercontent.com/rawphp/capabilities-cli/main/scripts/install.sh | VERSION=0.4.0 bash
curl -fsSL https://raw.githubusercontent.com/rawphp/capabilities-cli/main/scripts/install.sh | CAPABILITIES_INSTALL_DIR="$HOME/bin" bash
```

### Manual (macOS / Linux)

```bash
VERSION=0.4.0   # or latest from Releases
OS=$(uname -s | tr '[:upper:]' '[:lower:]')
ARCH=$(uname -m); case "$ARCH" in x86_64) ARCH=amd64;; aarch64|arm64) ARCH=arm64;; esac

curl -fsSL "https://github.com/rawphp/capabilities-cli/releases/download/v${VERSION}/capabilities_${VERSION}_${OS}_${ARCH}.tar.gz" \
  | tar -xz -C /tmp capabilities
mkdir -p ~/.local/bin
install -m 755 /tmp/capabilities ~/.local/bin/capabilities
```

### Windows

1. Download `capabilities_*_windows_amd64.zip` (or `arm64`) from
   [Releases](https://github.com/rawphp/capabilities-cli/releases).
2. Extract `capabilities.exe` into a folder on your **user** `PATH`.
3. Run `capabilities version`.

Windows binaries may be unsigned unless Authenticode secrets are configured.
macOS release assets may be **Developer ID signed and notarized**.

### Self-update (macOS / Linux)

Once installed, upgrade to the **latest** GitHub Release without re-running the curl one-liner:

```bash
capabilities self-update
```

| | `self-update` | `scripts/install.sh` |
|---|---------------|----------------------|
| **When** | You already have a binary and want the latest | First install, pin a version, or choose install dir |
| **Version** | **Latest only** (no pin) | Latest, or pin with `VERSION=` |
| **Install dir** | Replaces **this** executable in place | `~/.local/bin` (or `CAPABILITIES_INSTALL_DIR`) |
| **Platforms** | **darwin and linux only** | darwin / linux (Windows: manual zip) |
| **Auth** | None (public Releases) | None |

Behaviour:

- Downloads the latest release of `rawphp/capabilities-cli` and verifies **`checksums.txt`** before replace (fail closed if missing or mismatched).
- When your binary was built with a pinned release key, **`checksums.txt.sig`** must also verify against it (fail closed if missing or invalid).
- **Already up-to-date** → exit **0** with a short message (not an error).
- Atomic replace when the install path is **writable**.
- If the path is **not writable** (e.g. under `/usr/local` without permission), fails closed and points you at `scripts/install.sh` / `CAPABILITIES_INSTALL_DIR` into a directory you own (default `~/.local/bin`).
- Non-interactive; does **not** touch auth/session stores.

Windows: use [manual install](#windows) from Releases — `self-update` is not supported there.

### Build from source

```bash
# package root (monorepo: packages/capabilities-cli)
go test ./...
go build -o capabilities ./cmd/capabilities
```

Cross-compile: [build-matrix.md](build-matrix.md).

---

## Quick start

```bash
# 1. Login (stores token + base URL under a profile)
capabilities auth login \
  --base-url=https://app.example.com \
  --token="$TOKEN"
  # optional: --profile=myapp   (default profile name is "default")

# 2. Confirm (token is never printed)
capabilities auth status

# 3. Discover what this deployment exposes
capabilities catalog

# 4. Invoke (name from catalog — not invented here)
capabilities run <capability.name> --input='{}'

# Agents: machine map
capabilities catalog --json
```

---

## Principles

- HTTP client only; `caller: cli` is **server-derived** from credentials.
- Never spoof client-claimed caller headers (e.g. `X-Capabilities-Caller`).
- Local JSON Schema validation is UX (type, required, structure, and portable
  string formats); **server is law** and always re-validates (D-004).
- Every `run` sends `Idempotency-Key` (UUID unless `--idempotency-key` / `--retry-last`).
  `--retry-last` reuses the last key, and never switches keys by itself: a server error does
  not prove the operation did not happen. A server that stored a failure on the key replays it
  for that key, and its message says to check before retrying with a new key. After a 500 with
  a retryable `internal` error the CLI prints a new key; `--retry-last --idempotency-key=<key>`
  sends the same input under it.
- Binary name is `capabilities` — not Artisan.
- No multi-language CLI matrix in v0.2 (Go only).

---

## Configuration & storage

Default config root: **`~/.config/capabilities`**.

```text
~/.config/capabilities/
  profiles/
    default/                 # or any --profile name
      token                  # 0600
      config.json            # { "base_url": "https://..." }
      schemas/               # cached catalog schemas
      last_run.json          # last Idempotency-Key + input (for --retry-last)
```

Tokens are **not** printed by `auth status`.

---

## Authentication

```bash
capabilities auth login --base-url=URL [--token=PAT] [--code=OAUTH] [--profile=NAME] [--json]
capabilities auth logout [--profile=NAME]
capabilities auth status [--json] [--profile=NAME]
capabilities auth list [--json]
capabilities auth profiles [--json]
```

| Login style | How |
|-------------|-----|
| PAT / API token | `--token=...` |
| OAuth code | `--code=...` |
| Device code | omit token and code (API-driven device flow) |

`login` always requires `--base-url`.

Full detail: **[authentication.md](authentication.md)**.

---

## Multiple projects (profiles)

**One install of `capabilities`, many products.**

Each Laravel app / environment should get its **own profile**. Profiles isolate
token, base URL, and schema cache.

### Setup once per product

```bash
capabilities auth login \
  --profile=mesoprep \
  --base-url=https://mesoprep.example.com \
  --token="$MESOPREP_TOKEN"

capabilities auth login \
  --profile=yardpilot \
  --base-url=https://yardpilot.example.com \
  --token="$YARDPILOT_TOKEN"
```

### Use the right profile every time

```bash
capabilities catalog --profile=mesoprep
capabilities run some.capability --profile=mesoprep --input='{}'

capabilities catalog --profile=yardpilot
capabilities <domain> <verb> --profile=yardpilot --flag=value
```

`--profile` works on auth, catalog, describe, run, domain/verb invoke, and
approvals. Default when omitted: **`default`**. Names may use letters, digits,
`-` and `_` only; anything else (e.g. `prod.eu`) is rejected with a suggested
safe name, never rewritten.

### Shell aliases

```bash
alias cap-meso='capabilities --profile=mesoprep'
alias cap-yard='capabilities --profile=yardpilot'
cap-meso catalog
```

### List profiles

```bash
capabilities auth list [--json]
# alias:
capabilities auth profiles [--json]
```

Human output lists profile name, base URL, and logged-in status (**never tokens**). `--json` returns a machine envelope with a `profiles` array. You can still inspect directories under `~/.config/capabilities/profiles/` if needed.

Deep dive: **[authentication.md](authentication.md#multi-project--multi-deployment-profiles)**.

---

## Commands

```text
capabilities <command> [flags]
capabilities <domain> <verb> [flags]
```

### Common flags

| Flag | Role |
|------|------|
| `--profile=NAME` | Auth profile (default `default`) |
| `--base-url=URL` | Override deployment base URL for this invocation |
| `--json` | Machine / structured envelopes where applicable |
| `--human` | Short human summary on stderr for successful `run` (stdout stays machine envelope when combined with `--json`) |

Leading globals: `--profile`, `--base-url`, and presentation flags (`--json`, `--human`, `--flat`, `--include-schemas`, `--no-cache`, `--refresh`) may appear **before** the subcommand (e.g. `capabilities --profile=P --json catalog`).

### `auth`

```bash
capabilities auth login --base-url=URL (--token=TOKEN | device/browser flow) [--profile=NAME] [--json]
capabilities auth logout [--profile=NAME]
capabilities auth status [--json] [--profile=NAME]
capabilities auth list [--json]
capabilities auth profiles [--json]   # alias of list
```

See [Authentication](#authentication) and [authentication.md](authentication.md).

### `catalog`

```bash
capabilities catalog [--json|--flat] [--include-schemas] [--no-cache] [--refresh] [--profile=NAME]
```

Fetches from `GET /capabilities` via the HTTP client.

| Mode | Audience | Output |
|------|----------|--------|
| *(default)* | Humans | Domain index — domains + verb counts + next steps |
| `--flat` | Humans | Flat `name → domain verb` lines |
| `--json` | Agents | Machine envelope; may include `cli.domain` / `cli.verb`, `mapped_command`, `mapping_error` |
| `--include-schemas` | Agents | With list/JSON: include `input_schema` / `output_schema` in one round-trip |

### `describe`

```bash
capabilities describe <name> [--json] [--no-cache] [--profile=NAME]
```

JSON Schema, description, and `readOnly` / `idempotent` flags for one
capability. `readOnly` appears in `--json` only when true. `idempotent` appears
when the capability declares it, as the server sends it: `true`, `false`,
`"required"`, `"optional"` or `"none"`. It is the capability's idempotency-key
policy: `"optional"` (or `true`) honours a key when one is sent, `"required"` refuses
an invoke without one, `"none"` (or `false`) ignores keys. The policy applies only to
mutating capabilities: when `readOnly` is true the server ignores keys whatever
`idempotent` says, and a server with idempotency turned off ignores them for every
capability. Compare the value; do not test whether the key is present or truthy,
since `"none"` is truthy.

`describe`, `run` and domain/verb invokes print a one-line **stderr** warning when
the capability is deprecated (`capability "x" is deprecated; successor: y`) or
past its `sunset_at` date; stdout is unchanged.

### `run` and `<domain> <verb>`

```bash
capabilities run <name> [flags]
capabilities <domain> <verb> [flags]
```

See [Invoking capabilities](#invoking-capabilities).

### `approvals`

```bash
capabilities approvals                              # usage; exit 0 (no auth)
capabilities approvals accept <id> [--profile=NAME]
capabilities approvals reject <id> [--profile=NAME]
```

Missing `<id>` on accept/reject → exit **2** with a short usage line (not full help dump).
An `<id>` that is not one URL path segment (see [Capability names](#capability-names))
→ exit **2** with a `validation_failed` envelope and no HTTP call.

### `version` / `self-update` / `help`

```bash
capabilities version
capabilities self-update [--json]                   # latest release; darwin/linux only
capabilities help
capabilities help run
capabilities <domain> --help
capabilities <domain> <verb> --help [--json]
capabilities run <name> --help                      # schema-first capability help
```

Bare `capabilities` and `--help` paths exit **0** (success).

`self-update` fetches the latest GitHub Release, requires `checksums.txt`, exits **0**
when already current, and fails closed on unwritable install paths or unsupported OS
(see [Self-update](#self-update-macos--linux)). With `--json`, stdout carries one
envelope: `{"ok":true,"data":{"outcome":"updated|already_latest","current_version","latest_version"}}`
or a D-018 error (`code: "internal"`, `retryable: true` for network/resolve failures);
the human diagnostic stays on stderr.

Reserved meta-commands always win over domain tokens of the same name:
`auth` · `catalog` · `describe` · `run` · `approvals` · `version` · `self-update` · `help`.
The token **`mcp` remains reserved forever** (cannot be a synthesis domain) but
is **not** a runnable command — product MCP is server-side / HTTP only.

---

## Discovery (catalog & domain/verb)

After auth:

```bash
capabilities catalog                         # human domain index
capabilities catalog --json                  # agent map
capabilities <domain> --help                 # verbs under a domain
capabilities <domain> <verb> --help --json   # capability_help envelope
```

Human help wraps long descriptions to the line width instead of printing each
one as a single line. The width is the terminal's when stdout is a terminal,
never less than 60 columns, and 100 columns when stdout is a pipe or a file.
Words are never split and no text is cut. `--json` help is not wrapped.

Domain help lists each verb with its canonical name and description. A long
description continues on the next lines, indented to the column where it
starts. VERB and NAME widen to their longest value, so a long verb or name
still gets one space before the next column. Piped, at 100 columns:

```text
$ capabilities people --help | cat
people — domain capabilities

VERBS:
  add                   people.add                   Add a person.
  update-import-columns people.update_import.columns Update the column mapping of a people import
                                                     that is still in review. Pass the import id.
```

When the line would leave the description column fewer than 24 columns (a
narrow terminal, or a long verb or name), each description goes on its own
lines under its row, indented six spaces:

```text
$ capabilities people --help          # 60-column terminal
people — domain capabilities

VERBS:
  add                   people.add
      Add a person.
  update-import-columns people.update_import.columns
      Update the column mapping of a people import that is
      still in review. Pass the import id.
```

When VERB and NAME are themselves wider than the line, the columns are
dropped: verb and name sit one space apart, and a pair still wider than the
line puts the name on its own line, indented four spaces:

```text
$ capabilities people --help          # 60-column terminal
people — domain capabilities

VERBS:
  add people.add_from_import.with_columns
      Add a person.
  update-import-columns-now
    people.update_import.columns.mapped
      Update the column mapping of a people import that is
      still in review. Pass the import id.
```

So every line of the verb list fits the line width, except where one item is
too long for the room its indent leaves: a verb longer than the line less 2
columns, a name longer than the line less 4, or a single description word
longer than the room left for the description. Such an item is printed whole
and runs past the line.

Verb help prints `<domain> <verb>` alone on the title line, then the
capability's description as its own paragraph, wrapped from column 0.

Verb help lists each input field in an INPUT table. DESCRIPTION, the last
column, is the field's schema `description`, or `-` when it has none. A
description longer than the line continues on the next lines under the
column and is never cut. When the columns before it leave less than 24
columns, the description keeps 24 and runs past the line width. On a
terminal 120 columns wide:

```text
$ capabilities leave request --help
...
INPUT:
  NAME             TYPE         REQUIRED PASS       CONSTRAINTS              FLAG            DESCRIPTION
  end_date         string       yes      flag       format="date"            --end-date      Last day of leave.
  leave_type_id    integer      yes      flag       minimum=1                --leave-type-id Leave type id. List the ids
                                                                                             with capabilities
                                                                                             leave_type list.
  note             string       no       flag       maxLength=500            --note          -
  start_date       string       yes      flag       format="date"            --start-date    First day of leave.
```

With `--json`, each row in `data.fields` carries the same text under
`description`; a field with none has no `description` key. Only top-level
properties are listed; `capabilities describe <name>` shows nested ones.

Unmapped capabilities (no usable `cli` metadata / name shape) remain available
via `run` / `describe` only.

---

## Invoking capabilities

```bash
capabilities run <name> \
  [--input=JSON | --input-file=PATH | scalar flags] \
  [--idempotency-key=KEY] [--retry-last] \
  [--no-cache] [--human] \
  [--profile=NAME] [--base-url=URL]
```

Local checks use the cached schema. When the cached schema rejects the input,
the CLI fetches the live schema once and re-checks before exiting **2**, so a
server-side schema change never blocks valid input. A server `validation_failed`
drops the cached schema so the next run fetches it fresh.

### Input merge rules

1. Base body = `--input` / `--input-file` (or `{}`).
2. Each scalar flag overwrites that key (**flag wins**). The flag name is the
   property name with `_` replaced by `-` (`customer_id` → `--customer-id`,
   `amountCents` → `--amountCents`); `--help` lists the exact flags.
3. Properties whose flag names collide (`line_no` and `line-no`), `oneOf` /
   `anyOf` / `allOf` properties, and object/array fields are **JSON-only** (no flag form).
4. Unknown flags or json-only fields as flags → exit **2**.
5. All-optional schema may POST `{}`.
6. Missing required fields → exit **2** (use `--help` for schema).
7. Invalid string formats (when the schema declares `format`) → exit **2** before
   network. Portable formats: `date`, `date-time`/`datetime`, `time`, `email`,
   `uri`/`url`, `uuid`. Example stderr:
   `local schema validation failed (date: invalid date format (expected YYYY-MM-DD))`.
   Unknown formats are not enforced locally. The local subset may reject values
   the server would accept; the server still re-validates (D-004).

### Capability names

A capability name (for `run`, `describe`, `run <name> --help`, and domain/verb
dispatch) must be one URL path segment: not empty, `.` or `..`, and no `/`,
`\`, `%`, `?`, `#`, whitespace or control characters. Anything else exits **2**
with a `validation_failed` envelope and no HTTP call. Dotted and kebab names
(`billing.create-invoice`) are fine.

### Flow (single path)

merge → load schema → local JSON Schema validate (type / required / structure /
string formats) → ensure Idempotency-Key → API version check
(`GET /capabilities/health`) → `POST /capabilities/{canonicalName}`.
Local validation failures exit **2** with no network call.

The version check refuses the invoke (exit **1**, no POST) when the server's
`data.api_version` differs from the version this CLI speaks; the message says
whether to run `capabilities self-update` or upgrade the server package. An
unknown version (older server, gated health, transport error) does not block
the run.

### Examples (placeholders)

```bash
capabilities run <name> --input='{"customer_id":1}' --profile=mesoprep

capabilities <domain> <verb> --customer-id=1 --human --profile=mesoprep

capabilities run <name> --retry-last   # after a network failure: same key, same body
```

`--retry-last` reuses the last `Idempotency-Key`. With no `--input`, `--input-file`, or field
flags it also resends the last input when that run was the same capability, so the server
replays instead of returning a conflict.

There is no tenant flag: the server derives tenant scope from your token (D-003).

`--human` writes a **short one-line** summary to **stderr** (e.g. `ok get_today_meals date=…`);
stdout remains the machine envelope. Do not parse `--human` stderr for full payload data.

---

## Agents

Summary:

1. Always pass `--profile=` when more than one product is configured.
2. Discover with `catalog --json` (add `--include-schemas` for one-shot schemas); invoke with `run` or mapped domain/verb.
3. Parse **stdout**; branch on **exit code**. Help/usage exits **0**.
4. Do **not** run `capabilities mcp` — CLI MCP stdio is removed. Use the server’s product MCP (`laravel/mcp`) or this HTTP CLI (`catalog` / `run` / `--json`).

Full guide: **[agents.md](agents.md)**.

---

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Success **or help/usage** (bare binary, `--help`, bare `approvals`) |
| 1 | Internal error |
| 2 | `validation_failed` (also incomplete `approvals accept\|reject`) |
| 3 | Unauthenticated / forbidden / `capability_not_in_profile` |
| 4 | `approval_required` |
| 5 | Domain error / conflict / not_found / output_invalid / `gone` / `expired` / `not_configured` |
| 6 | Rate limited |

The server's `error.cli_exit` (1–6) wins when present; this table is the fallback.
These codes are part of the CLI contract (stable for automation).

---

## Troubleshooting

| Symptom | Likely fix |
|---------|------------|
| `auth login requires --base-url` | Pass `--base-url` |
| Missing base URL on later commands | Re-login or pass `--base-url` |
| Exit 3 | Wrong/missing token or profile; re-login |
| `invalid profile name "…"` | Use letters, digits, `-`, `_` (the error suggests a safe name) |
| `capability API redirected to …; redirects are not followed` (exit 1) | Re-login with `--base-url` set to the redirect's scheme and host |
| `server speaks capability API vN but this CLI speaks vM` (exit 1) | `capabilities self-update`, or upgrade `rawphp/laravel-capabilities` on the server |
| Exit 2 before network | Local schema validation against the live schema — fix the JSON (a stale cached schema is re-checked automatically) |
| Exit 4 | Approval required — `approvals accept/reject` |
| Capability missing from `catalog`, or `run` says `not_found` | Token lacks the `capabilities:cli` ability, so the server treats you as an `http` caller — see [authentication.md](authentication.md#tokens-must-carry-the-cli-ability) |
| Wrong product’s data | You used the wrong `--profile` |
| `command not found: capabilities` | Install path not on `PATH` (`~/.local/bin`) |
| `self-update` not writable | Reinstall via `scripts/install.sh` into a dir you own (`CAPABILITIES_INSTALL_DIR`, default `~/.local/bin`) |
| `self-update` unsupported OS | darwin/linux only — on Windows download from [Releases](https://github.com/rawphp/capabilities-cli/releases) |
| Gatekeeper / notarization (macOS) | Prefer release builds from GitHub; see [release-signing.md](release-signing.md) |

Monorepo troubleshooting (broader product):  
[Product CLI section](https://github.com/rawphp/laravel-capabilities-monorepo/blob/main/docs/troubleshooting.md#product-cli).

---

## Security

- Store tokens only via `auth login` (profile store modes `0600` / dir `0700`).
- Never put PATs in agent prompts, git, or chat logs.
- Prefer device/OAuth flows where available for interactive use.
- Treat `~/.config/capabilities/profiles/` as secret material.
- Agents inherit the same profile token — scope profiles tightly per product.

---

## Related

| Resource | Link |
|----------|------|
| Docs index | [README.md](README.md) |
| Auth & multi-profile | [authentication.md](authentication.md) |
| Agents & MCP | [agents.md](agents.md) |
| Package README | [../README.md](../README.md) |
| Changelog | [../CHANGELOG.md](../CHANGELOG.md) |
| Server HTTP API | [laravel-capabilities user guide](https://github.com/rawphp/laravel-capabilities/blob/main/docs/user-guide.md) |
| Monorepo design | [laravel-capabilities-monorepo](https://github.com/rawphp/laravel-capabilities-monorepo) |
| Maintainer release path | [release-path.md](release-path.md) |
| Signing secrets | [release-signing.md](release-signing.md) |

### How you know it worked

```bash
capabilities version
capabilities auth login --base-url=https://app.example.com --token=***
capabilities auth status      # logged_in=true, no token printed
capabilities catalog
capabilities run …            # exit 0 on success
```
