# Versioning and packaging

How Laravel Capabilities packages are versioned and how consumers install them **today**. Coordinated monorepo `v*` tags and CLI GitHub Releases may already exist; this does **not** claim Packagist listings or a stable **1.x** public API.

## Packages, remotes, changelogs

| Package | Monorepo path | Public package repo | Artifact | Changelog |
|---|---|---|---|---|
| Core bus | `packages/laravel-capabilities` | [rawphp/laravel-capabilities](https://github.com/rawphp/laravel-capabilities) | Composer `rawphp/laravel-capabilities` | [CHANGELOG](../packages/laravel-capabilities/CHANGELOG.md) |
| Messaging | `packages/laravel-capabilities-messaging` | [rawphp/laravel-capabilities-messaging](https://github.com/rawphp/laravel-capabilities-messaging) | Composer `rawphp/laravel-capabilities-messaging` | [CHANGELOG](../packages/laravel-capabilities-messaging/CHANGELOG.md) |
| AI turns | `packages/laravel-capabilities-ai` | [rawphp/laravel-capabilities-ai](https://github.com/rawphp/laravel-capabilities-ai) | Composer `rawphp/laravel-capabilities-ai` | [CHANGELOG](../packages/laravel-capabilities-ai/CHANGELOG.md) |
| Product CLI | `packages/capabilities-cli` | [rawphp/capabilities-cli](https://github.com/rawphp/capabilities-cli) | Go module + binary `capabilities` | [CHANGELOG](../packages/capabilities-cli/CHANGELOG.md) |
| Rust crate | `packages/laravel-capabilities-rust` | [rawphp/laravel-capabilities-rust](https://github.com/rawphp/laravel-capabilities-rust) | crates.io crate `laravel-capabilities` | [CHANGELOG](../packages/laravel-capabilities-rust/CHANGELOG.md) |

Release notes live **per package**, Keep a Changelog style, with an `[Unreleased]` section and a pre-stable `0.x` note until `1.0.0`.

**Umbrella:** this monorepo is not an install target. Product boundaries per package: root [README — Scope](../README.md#scope-product-boundary).

## Monorepo → five package remotes (on push)

Source of truth for day-to-day development is this monorepo. Publication of package trees is automated:

| Trigger | What happens |
|---|---|
| Push to monorepo `main` | [`.github/workflows/split-packages.yml`](../.github/workflows/split-packages.yml) rsyncs each `packages/<name>/` tree into the matching public repo’s `main` (package root becomes repo root). Package-root `tests/` (PHP and the Rust crate) and `phpunit.xml` are excluded: the unit suites only run in the monorepo. The excludes live in [`scripts/mirror-package.sh`](../scripts/mirror-package.sh); the `rust-mirror` job in `tests.yml`, which the split runs first, builds a consumer of that mirror as a Cargo git dependency (`scripts/check-rust-mirror.sh`) |
| Push monorepo tag `v*` | Same workflow force-updates that tag on **each** package remote (for Packagist / releases). The tag points at a sync commit built off to the side of package-remote `main` (parent: that `main`); a tag run **never** moves package `main`, so a tag cut off monorepo `main` (hotfix) cannot roll `dev-main` back |
| Manual | `workflow_dispatch` on the same workflow — only from `main` (syncs `main`) or a `v*` tag (re-publishes that tag); any other ref is a no-op |

### Test gate (split blocked until green)

Split / package-remote publish is **gated on green monorepo unit tests**. The split workflow’s `split` job `needs:` a reusable call to [`.github/workflows/tests.yml`](../.github/workflows/tests.yml) (PHP 8.2 Pest with pcov via `composer coverage:core` / `coverage:messaging` / `coverage:ai` on the committed lock, and `gofmt -l` + `scripts/coverage.sh` (`go test -coverprofile ./...`) for the CLI). If any unit suite fails, package trees and tags are **not** mirrored.

| Surface | CI |
|---|---|
| PR + push to `main` | `tests.yml` runs unit suites standalone |
| Split (`main`, `v*` tags, `workflow_dispatch`) | Same suites via `workflow_call` before any rsync / tag force-push |
| Declared PHP / Laravel range | `php-compat` cells re-resolve without the lock: PHP 8.2 + illuminate `^11.0` (`prefer-lowest`) and PHP 8.5 + illuminate `^13.0` (`prefer-stable`). The lock job covers PHP 8.2 + Laravel 12 |
| Coverage floor | **95%** line coverage per PHP package (`pest --coverage --min=95`) and on the Go module total, main PHP job + Go job only (`php-compat` cells run without coverage) |
| Packagist API | **Not** enforced here (Packagist remains human checklist) |

The PHP job also runs two static gates before the suites, and `scripts/release.sh` runs the same commands:

| Gate | Command | Config |
|---|---|---|
| Pint | `composer format:test` | `pint.json` |
| PHPStan | `composer analyse` | `phpstan.neon`: package `src/` of core, messaging, AI at **level 1**, no baseline |

Level 1 is the highest level that passes today without a baseline. Level 2 mostly reports Eloquent magic attributes on package models. The intent is to raise the level one step at a time as those are typed, toward the `max` target in `AGENTS.md`. Each raise must pass cleanly; do not add a baseline to climb.

Split runs use one concurrency group per ref (`split-packages-<ref>`) with `cancel-in-progress: false`, so a running split is never cancelled mid-matrix and never leaves a package remote partially mirrored. Main runs serialize: a newer pending main run replaces an older pending one, because the latest tree wins. Each tag has its own group, so a later main push cannot cancel a pending tag run and drop that release. Main and tag runs do not race on package `main`, because a tag run pushes only its tag. A tag run that overlaps a main run may point at a sync commit whose parent is the previous package `main`; that is the same side-commit shape a hotfix tag already has.

**Implications:**

- Consumer VCS installs and Packagist submissions use the **package repos**, not `laravel-capabilities-monorepo`.
- Package `README.md`, `docs/user-guide.md`, and `CHANGELOG.md` must work standalone after split (no relative links into monorepo-only `docs/`).
- PHP package remotes ship no test suite: the split drops `tests/` and `phpunit.xml`, package `composer.json` files carry no `require-dev` / `autoload-dev` / `test` script, and each package `.gitattributes` export-ignores the same paths from dist archives. The monorepo is the only test authority.
- Monorepo design docs (`docs/spec.md`, tutorials, inventory) stay monorepo-only; link them with absolute monorepo URLs if a package doc needs them.

Setup (repo secrets / empty package remotes) is documented in the workflow file header.

## Local release command (maintainer)

**Sole gate + tag + push + crates.io publish path:** [`scripts/release.sh`](../scripts/release.sh) (agent UX: `.claude/commands/release.md` / `/release`).

| Step | What it does |
|---|---|
| Preflight | `main`/`master` only, clean tree, fetch tags, `HEAD` vs `origin` rules |
| Version | `patch` / `minor` / `major` / explicit `vX.Y.Z` (first release: patch/minor → `v0.1.0`) |
| Release notes + crate version | Every `packages/*/CHANGELOG.md` has exactly one `## [Unreleased]` and a `## [X.Y.Z]` section for the tag; `packages/laravel-capabilities-rust/Cargo.toml` `[package]` version and its `Cargo.lock` `laravel-capabilities` entry both read `X.Y.Z`. A real release refuses before the confirm and the `--squash` push; `--dry-run` only warns |
| Rust preflight | Unless `--skip-rust` (dry-run only): `cargo` and `cargo llvm-cov` on `PATH`, and `rustc` in `packages/laravel-capabilities-rust` is exactly the toolchain the CI Rust job pins. Runs before the confirm and the `--squash` push |
| crates.io credential | A real release refuses before the confirm and the `--squash` push when `CARGO_REGISTRY_TOKEN` is not set and `${CARGO_HOME:-~/.cargo}/credentials.toml` does not exist (run `cargo login`). It warns, without refusing, when `CARGO_REGISTRY_TOKEN` is set but empty, or when it is unset and `credentials.toml` has no `[registry]` token. If cargo keeps the token in a credential provider such as a keychain, export `CARGO_REGISTRY_TOKEN` for the release. The check proves a credential is configured, not that it is valid or owns the crate. `--dry-run` skips the check |
| Optional `--squash` | Fold the commits not yet on origin (`origin/<branch>..HEAD`, e.g. the CHANGELOG promotion) into one clean commit (`-m` message) and push the branch as a fast-forward. Refuses when nothing is unpushed; history already on origin is never rewritten, and the script never force-pushes |
| Gates | `composer format:test` (Pint) + `composer analyse` (PHPStan) + `composer test` (core + messaging + AI Pest) + `gofmt -l` + `composer test:cli` (`go test ./...`), with no PHP or Go coverage floor (CI enforced those on the PR). Then the CI Rust job's commands in `packages/laravel-capabilities-rust`: `cargo fmt --check`, `cargo clippy --all-targets` and `cargo test` (each plain and with `--features mysql,postgres,sqlite`), and `cargo llvm-cov --features mysql,postgres,sqlite --ignore-filename-regex 'src/laravel_db\.rs' --fail-under-lines 95`. Last, `cargo publish --dry-run --locked` packages and verifies the crate without uploading it; a failure stops before the tag. `--skip-rust` skips it with the Rust gates |
| Tag + push | Annotated monorepo `v*` tag → `git push origin refs/tags/…` → split workflow + CLI GoReleaser |
| crates.io publish | After the tag push, `cargo publish --locked` in `packages/laravel-capabilities-rust` publishes `laravel-capabilities` X.Y.Z. A crates.io version can never be deleted. Before publishing, the script prints the rerun command, which checks out the tag first (`git -C <root> checkout --detach vX.Y.Z && (cd <root>/packages/laravel-capabilities-rust && cargo publish --locked)`), so a retry uploads the tagged tree, and the command that returns the checkout to the branch afterwards (`git -C <root> checkout <branch>`). A failed publish exits non-zero with the tag left pushed and ends with those two commands. First check whether X.Y.Z is already on crates.io: open `https://crates.io/crates/laravel-capabilities/X.Y.Z`, or run `(cd / && cargo info laravel-capabilities@X.Y.Z)` (run inside the crate, `cargo info` shows the local package, marked `(from ./)`, and proves nothing). If it is there, the release is complete. Otherwise fix the cause (token, network, crates.io) and run the printed commands. If the fix needs a change to the tagged tree, do not publish X.Y.Z: make the next patch release. Never delete, move or re-create the tag |

```bash
# Dry-run (gates only; no tag/push, no crates.io publish):
./scripts/release.sh --dry-run

# Release (CHANGELOG promotion already pushed):
./scripts/release.sh --yes patch

# Fold the unpushed promotion commit(s) into one release commit:
./scripts/release.sh --yes --squash -m "Release v0.6.0" minor

# Ship-path self-test (no full suites / no network; CI runs it in the PHP job):
bash scripts/lib/test-release.sh
```

Do **not** hand-roll a parallel tag path. Packagist submit remains the human checklist below; the script does not publish to Packagist. It does publish the Rust crate to crates.io.

## 0.x pre-stable expectations

- While major version is **0**, the public surface is **pre-stable**: breaking changes may land without a `1.0.0` major bump (SemVer allows this on 0.x).
- Prefer pinning a **git commit/tag** or a **path** checkout over floating `*@dev` in production apps.
- Unit-tested monorepo green ≠ “API frozen for production consumers.” Treat the inventory and package tests as the behavioural contract.
- `1.x` stability, Packagist versions, and signed CLI binaries are **future** — not asserted here.

## Install today

### Path repository (monorepo contributors / local symlink)

Root `composer.json` path-requires the PHP packages for local work. In an app next to a monorepo clone:

```json
{
  "repositories": [
    {
      "type": "path",
      "url": "../laravel-capabilities-monorepo/packages/laravel-capabilities",
      "options": { "symlink": true }
    },
    {
      "type": "path",
      "url": "../laravel-capabilities-monorepo/packages/laravel-capabilities-messaging",
      "options": { "symlink": true }
    },
    {
      "type": "path",
      "url": "../laravel-capabilities-monorepo/packages/laravel-capabilities-ai",
      "options": { "symlink": true }
    }
  ],
  "require": {
    "rawphp/laravel-capabilities": "*@dev",
    "rawphp/laravel-capabilities-messaging": "*@dev",
    "rawphp/laravel-capabilities-ai": "*@dev"
  }
}
```

Adjust `url` to your checkout layout.

### VCS repository (package remotes — preferred for app integrators)

Point Composer at the **split package repos** (updated on monorepo push):

```json
{
  "repositories": [
    {
      "type": "vcs",
      "url": "https://github.com/rawphp/laravel-capabilities"
    },
    {
      "type": "vcs",
      "url": "https://github.com/rawphp/laravel-capabilities-messaging"
    },
    {
      "type": "vcs",
      "url": "https://github.com/rawphp/laravel-capabilities-ai"
    }
  ],
  "require": {
    "rawphp/laravel-capabilities": "dev-main",
    "rawphp/laravel-capabilities-messaging": "dev-main",
    "rawphp/laravel-capabilities-ai": "dev-main"
  }
}
```

Do **not** VCS-require the monorepo URL expecting Composer to find nested package roots — Packagist and Composer expect `composer.json` at the repository root, which is true on the package remotes after split.

### Go CLI

```bash
# from monorepo
cd packages/capabilities-cli
# or clone https://github.com/rawphp/capabilities-cli
go test ./...
go build -o capabilities ./cmd/capabilities
```

Install from module path / built binary — not Composer. See the CLI package README.

### Rust crate

```bash
cargo add laravel-capabilities --features mysql
```

Published on crates.io as `laravel-capabilities`: `scripts/release.sh` runs `cargo publish --locked` after each tag push, so every crates.io version matches a monorepo release tag. To pin a commit that is not released yet, use a Cargo git dependency on the package remote (`cargo add --git https://github.com/rawphp/laravel-capabilities-rust laravel-capabilities --rev <commit> --features mysql`). Tags on the package remote start with the release after v0.13.0; v0.13.0 itself is tagged only on the monorepo (`--git https://github.com/rawphp/laravel-capabilities-monorepo --tag v0.13.0`) and is not on crates.io. See the crate README.

## Composer version field and branch-alias

| Mechanism | Policy |
|---|---|
| `"version"` in package `composer.json` | **Not set.** Tags (when created) define versions for VCS/Packagist. |
| `extra.branch-alias` | **Set** on all three PHP packages: `dev-main` → `0.x-dev`. |
| Git tags | Human-gated on the monorepo; mirrored to package remotes by the split workflow. |
| Packagist | **Not claimed** until human submit + first tag. Root README install snippets are the intended end-state. |

Messaging and AI require core as `"rawphp/laravel-capabilities": "self.version"`. Coordinated `v*` tags hit every package, so sibling tag `v0.Y.Z` installs only with core `v0.Y.Z` (the set CI tested), and `dev-main` pairs with core `dev-main`. Composer refuses mixed pairs such as messaging `v0.3.0` with core `v0.5.3`. Path / symlink monorepo installs resolve because all packages share the checkout's version. The release script needs no constraint bump.

### Branch-alias consistency (0.x-dev policy)

All three Composer packages **must** keep:

```json
"extra": {
  "branch-alias": {
    "dev-main": "0.x-dev"
  }
}
```

| Package | Path | Expected alias |
|---|---|---|
| Core | `packages/laravel-capabilities/composer.json` | `dev-main` → `0.x-dev` |
| Messaging | `packages/laravel-capabilities-messaging/composer.json` | `dev-main` → `0.x-dev` |
| AI | `packages/laravel-capabilities-ai/composer.json` | `dev-main` → `0.x-dev` |

- Do **not** set a top-level `"version"` field in package `composer.json`.
- Do **not** alias `dev-main` to a concrete `0.Y.Z`.
- Go CLI has no Composer `branch-alias`; its version story is git tags + module path.

## Git tag naming (exact pattern)

**Exact tag name pattern (monorepo-wide, coordinated):**

```text
v0.<minor>.<patch>
```

Examples: `v0.1.0`, `v0.1.1`, `v0.2.0`.

| Rule | Detail |
|---|---|
| **Prefix** | Leading lowercase `v` is required (`v0.1.0`, not `0.1.0`). |
| **SemVer body** | `0.Y.Z` only while pre-stable (major stays `0`). |
| **Scope** | One coordinated monorepo tag. The split workflow mirrors the same tag name onto each package remote. |
| **Not used (v0.x)** | Package-scoped tags such as `laravel-capabilities/v0.1.0`. |
| **Current line** | Monorepo already has coordinated `v*` tags (through `v0.5.3`, a hotfix tag; `v0.5.2` is the latest on `main`); next cut is the next SemVer step, not a first-ever tag. |
| **Annotated preferred** | `git tag -a v0.Y.Z -m "…"` on the monorepo. |
| **Push** | Tag create/push on the monorepo are human-gated; package remotes receive the tag via CI. |

### CHANGELOG ↔ tag handoff (Keep a Changelog)

Per package `CHANGELOG.md`:

1. Keep a top **`## [Unreleased]`** section while work lands on `main`.
2. When cutting tag `v0.Y.Z`, **move** Unreleased bullets into a new dated section:

   ```markdown
   ## [0.Y.Z] - YYYY-MM-DD
   ```

   (section title uses **no** leading `v`; the git tag keeps the `v` prefix.)
   Every package gets the section, even with nothing to report: write `No changes.` under it. Tags are lockstep, so each package remote shows every tag.
3. Leave `## [Unreleased]` empty (or with only “Notes”) for the next cycle. Keep exactly one `## [Unreleased]` per file.
4. Keep the **`## [0.x] — pre-stable`** policy banner until `1.0.0` is intentional.
5. Update footer compare/release links only after the tag exists on the **package** remote.

`scripts/release.sh` checks the structure before tagging: a real release refuses when any `packages/*/CHANGELOG.md` does not have exactly one `## [Unreleased]` or has no `## [0.Y.Z]` section for the tag it is about to cut (`--dry-run` only warns). It refuses the same way when the Rust crate's `Cargo.toml` `[package]` version or its `Cargo.lock` `laravel-capabilities` entry is not the tag without its `v`: set `version = "0.Y.Z"` and run `cargo update -p laravel-capabilities --offline` in `packages/laravel-capabilities-rust`, in the same promotion commit. Commit and push the promotion first.

**Hotfix tags:** a tag cut off `main` (e.g. `v0.5.3` on a fix branch) is outside `scripts/release.sh`. The split publishes it as a tag only; package `main` does not move. `release.sh` still bumps from the global max tag (so the next patch after `v0.5.3` is `v0.5.4`), but takes the commit range from the latest tag reachable from HEAD (`v0.5.2`), since the hotfix tag is not in `main`'s history.

**History:** tags `v0.1.0`–`v0.5.0` were cut before this rule, so their entries sit in one cumulative `[0.5.0]` section per package (`[0.5.1]` for AI). Tags with no section recorded no entries for that package.

## Packagist + git tag publish checklist (human steps)

**State:** Packagist publish remains a **residual** until a maintainer completes the manual checks below.
Automated package CI stays **unit-only** and must **not** call Packagist, create tags, or hold API tokens.

### Package names and publish surface

| Composer / artifact name | Monorepo path | Publish surface | VCS URL for Packagist |
|---|---|---|---|
| `rawphp/laravel-capabilities` | `packages/laravel-capabilities` | Packagist (Composer) | `https://github.com/rawphp/laravel-capabilities` |
| `rawphp/laravel-capabilities-messaging` | `packages/laravel-capabilities-messaging` | Packagist (Composer) | `https://github.com/rawphp/laravel-capabilities-messaging` |
| `rawphp/laravel-capabilities-ai` | `packages/laravel-capabilities-ai` | Packagist (Composer) | `https://github.com/rawphp/laravel-capabilities-ai` |
| `rawphp/capabilities-cli` (Go / binary `capabilities`) | `packages/capabilities-cli` | **Not Packagist** | GitHub Releases / install docs |

**Monorepo path layout (already solved by split):**

- Submit **package repo** URLs to Packagist (composer.json at repo root after split). Do **not** submit the monorepo URL as the package VCS.
- Messaging and AI depend on core — publish **core first**, then messaging and AI.
- Exactly three Composer packages; do not invent a fourth.

### Human checklist (maintainer)

1. **Prep**
   - [ ] `branch-alias` remains `dev-main` → `0.x-dev` on all three PHP packages (no top-level `"version"`).
   - [ ] CHANGELOGs: move `[Unreleased]` into a dated `## [0.Y.Z]` section before the tag.
   - [ ] Confirm monorepo unit suites green (`composer test`: core, messaging and AI).
   - [ ] Confirm split workflow has mirrored `main` to package remotes (and `SPLIT_GITHUB_TOKEN` is set).

2. **Packagist submit (each PHP package)**
   - [ ] Log into [Packagist](https://packagist.org/) with the org/maintainer account that owns `rawphp/*`.
   - [ ] **Submit package** for `rawphp/laravel-capabilities` → package repo URL above.
   - [ ] **Submit package** for `rawphp/laravel-capabilities-messaging` the same way (after core is listed).
   - [ ] **Submit package** for `rawphp/laravel-capabilities-ai` the same way (after core is listed).
   - [ ] Confirm package names match `composer.json` `name` fields exactly.

3. **VCS linkage**
   - [ ] Packagist shows the correct package git remote and default branch (`main`).
   - [ ] Package repositories are public (or Packagist has access).

4. **Auto-update webhook**
   - [ ] On each **package** git host, add Packagist’s auto-update webhook (or GitHub integration).
   - [ ] Fire a test push or use Packagist “Update” once to confirm the hook works.

5. **First git tag**
   - [ ] Prefer `./scripts/release.sh --yes [--squash -m "…"] v0.Y.Z` (runs gates, annotated tag, push). First target often `v0.1.0`.
   - [ ] Manual fallback only if needed: `git tag -a v0.Y.Z -m "…"` then `git push origin v0.Y.Z` — still require green `composer test` + `composer test:cli` first.
   - [ ] Split workflow mirrors the tag to package remotes; do **not** treat tag create as automated by monorepo unit CI alone.

6. **Verify public install**
   - [ ] After Packagist indexes the tag: `composer show rawphp/laravel-capabilities` (and messaging, AI) resolves a version.
   - [ ] On a **clean** Laravel app (no path repository): `composer require rawphp/laravel-capabilities` succeeds.
   - [ ] Only then update root README / consumer docs to drop “not on Packagist” residual wording for those packages.

7. **CLI binary distribution (not Packagist)**
   - Go CLI is **not** published via Packagist.
   - **Automated download path exists:** monorepo git tag `v*` → split mirrors into
     `rawphp/capabilities-cli` → package-owned GoReleaser workflow creates/updates a
     **GitHub Release** with multi-arch `capabilities` archives + checksums
     (unsigned by default; see package `docs/release-signing.md`).
   - **Signed** binaries remain residual **only while** child-repo platform-signing secrets
     are not configured (secret-gated soft path still publishes unsigned assets).
   - Source build / ad-hoc cross-compile stay documented for contributors; they are no longer
     the sole distribution path.

### Residual marker

| Surface | Residual until |
|---|---|
| Packagist listing for `rawphp/laravel-capabilities` | Human completes submit + webhook + first tag + `composer show` / clean `composer require` |
| Packagist listing for `rawphp/laravel-capabilities-messaging` | Same, after core (dependency order) |
| Downloadable `capabilities` CLI binary (unsigned multi-arch) | **Closed for automation** — GitHub Releases on `rawphp/capabilities-cli` after monorepo `v*` tag + split (GoReleaser). First public assets still need a human to cut/push a monorepo tag. |
| **Signed** `capabilities` CLI binary (macOS/Windows) | Child-repo signing secrets configured and verified on a real tag (secret-gated; unsigned publish still works without them) |

Until those human steps finish, **Packagist remains residual**. Root README consumer-readiness table must keep packaging as residual. Unit tests must not depend on Packagist availability.

## Durable persistence path (core)

Durable approval / idempotency in a host app is a **config + migrations** path — not Packagist-gated.

| Piece | Where |
|---|---|
| Default gateway for database drivers | `Rawphp\Capabilities\Persistence\QueryTableGateway` (Illuminate query builder) |
| Config | `approval.store`, `approval.connection`, `idempotency.driver`, `idempotency.connection` in published `config/capabilities.php` |
| Migrations tag | `php artisan vendor:publish --tag=capabilities-migrations` |
| Tables | `capabilities_approvals`, `capabilities_idempotency`, `capabilities_audit_outbox` (`MigrationCatalog`; the outbox holds audit records when `audit.driver` = `database`, the default) |
| Host override | Bind `TableGateway` in `AppServiceProvider` (see [first-capability tutorial](tutorials/first-capability.md#durable-stores-approvals--idempotency)) |

Package defaults: `approval.store` = `database`; `idempotency.driver` = `database` (aligned with approval for multi-worker durability). Set either to `memory` only for single-process tests. Missing connection on a database driver fails closed (no silent `ArrayTableGateway`). Full host walkthrough: [first-capability tutorial](tutorials/first-capability.md). Package notes: [core package README](../packages/laravel-capabilities/README.md#durable-persistence-querytablegateway).

This does **not** mean packages are on Packagist — install remains path or package-repo VCS until the human Packagist checklist above is complete.

## What this prep work does **not** do

- No Packagist publish, API tokens, or `composer publish` automation.
- No git tags created solely by versioning docs (tags are cut by humans / `scripts/release.sh`).
- No secrets, deploy keys, or live network release steps in-repo (split uses a configured `SPLIT_GITHUB_TOKEN` secret only).
- No claim that packages are already on **Packagist** (Composer `composer require` without VCS/path remains residual).
- No monorepo unit test that hits `packagist.org` or requires `composer show` against the public registry.

**Tags vs Packagist:** coordinated monorepo `v*` tags and package-remote mirrors (plus CLI GitHub Releases) may already exist. That does **not** mean Packagist listings are complete. Complete the **Packagist + git tag publish checklist** before claiming public install via Packagist; fill dated CHANGELOG sections when cutting each tag.

## AI package residuals (honesty)

`rawphp/laravel-capabilities-ai` is a library: host must bind context/tool seams; Packagist submit remains a **human** checklist after first monorepo `v*` tag mirrors the package remote. See UR-018/021 for HTTP/queue surface work and package CHANGELOG for Unreleased notes.
