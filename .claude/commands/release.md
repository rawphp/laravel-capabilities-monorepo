---
description: Monorepo release — quality gates, semver tag, package split + CLI GitHub Release.
argument-hint: "[patch|minor|major|vX.Y.Z] [--dry-run] [--squash] [-m MSG] [--yes]"
---

# /release — Laravel Capabilities monorepo release

Create a release for the **laravel-capabilities monorepo**.

**Ship path:** promote package CHANGELOGs (commit + push) → local gates → optional `--squash` (fold unpushed commits into one, fast-forward push) → annotated `v*` tag → `git push` tag → `cargo publish --locked` publishes the Rust crate `laravel-capabilities` to crates.io. The tag push also triggers GitHub Actions `split-packages.yml`, which mirrors `packages/*` to public remotes, and the CLI GoReleaser path builds GitHub Release binaries.

**Sole gate implementation:** `scripts/release.sh` is the only executable source of truth for quality gates, versioning, squash, tag, push, and the crates.io publish. This command only orchestrates UX (confirm with the user, pass an explicit bump, invoke the script, report). Do not re-run gates by hand and do not invent a second gate recipe.

## Arguments

Parse `$ARGUMENTS` (may be empty). Tokens map to `scripts/release.sh` flags:

| Token | Meaning |
|---|---|
| `patch` / `minor` / `major` | Semver bump from latest `v*` tag (local + origin max, even if cut off `main`) |
| `vX.Y.Z` | Explicit tag — must be strictly greater than latest when a latest exists |
| `--dry-run` | Preflight + gates only; do not tag, push or publish to crates.io |
| `--skip-php` | Skip PHP gates (Pint, PHPStan, Pest) — **only with `--dry-run`** |
| `--skip-cli` | Skip CLI gates — **only with `--dry-run`** |
| `--skip-rust` | Skip the Rust crate's cargo gates (fmt, clippy, test, llvm-cov) and the `cargo publish --dry-run --locked` check — **only with `--dry-run`** |
| `--yes` | Non-interactive after you have already confirmed with the user |
| `--squash` | Fold the commits **not yet on origin** (`origin/<branch>..HEAD`, e.g. the CHANGELOG promotion commit) into one clean commit, `git push` the branch (fast-forward), then gates/tag. Refuses when nothing is unpushed: history already on origin is never rewritten. |
| `-m` / `--message MSG` | Squash commit message (requires `--squash`). Default: `Release <tag>`. |

### Version policy (explicit bump only)

Bump is **explicit**. Pass `patch`, `minor`, `major`, or `vX.Y.Z`.

- When the bump is omitted, **`scripts/release.sh` defaults to `patch`**.
- **Do not** invent `minor` / `major` from commit messages or heuristics.
- First release (no `v*` tags): `patch`/`minor` → `v0.1.0`, `major` → `v1.0.0`.

State the chosen version (and that it was explicit or script-default patch) in one sentence, then proceed.

## Hard rules

1. **Never** force-push (the script never does). Never delete remote tags.
2. **Never** skip failing quality gates. Fix or abort — gates are whatever `scripts/release.sh` runs.
3. **Never** create a tag on a dirty working tree.
4. **Never** release from a branch other than `main` or `master`.
5. Side effects (tag + push, squash + branch push, crates.io publish) need **explicit user confirmation** in this turn unless they already said e.g. "release patch now" / "ship it" / passed `--yes` after agreeing.
6. A real release needs a crates.io credential (`CARGO_REGISTRY_TOKEN` set, or the `credentials.toml` that `cargo login` writes); the script refuses before the confirm without one. It checks presence only: an empty or invalid token passes and fails the publish after the tag push. If `cargo publish --locked` fails after the tag push, the tag stays. First check whether the version is already on crates.io (`https://crates.io/crates/laravel-capabilities/X.Y.Z`, or `cargo info` run outside the crate: inside it, `cargo info` shows the local package, marked `(from ./)`); if not, fix the cause and rerun the publish with the command the script prints, which checks out the tag first, then return to the branch with the command printed after it. If the fix needs a change to the tagged tree, make the next patch release instead. **Never** re-tag, delete or move the tag to retry the publish.

## Procedure

### 1. Preflight (read-only)

From the monorepo root:

```bash
git rev-parse --show-toplevel
git status -sb
git rev-parse --abbrev-ref HEAD
git fetch origin --tags
git tag -l 'v[0-9]*.[0-9]*.[0-9]*' --sort=-v:refname | head -5
git log --oneline -20
```

If dirty or not on main/master: stop and report.

### 2. Confirm the plan

Tell the user:

- latest tag (or "none — first release")
- proposed new tag
- gates: the "Quality gates" block of `./scripts/release.sh --help` — do not restate them from memory
- that the tag push triggers **package split** + **CLI GitHub Release** (not Forge)
- that after the tag push the script runs `cargo publish --locked`, publishing `laravel-capabilities X.Y.Z` to **crates.io**; a crates.io version can never be deleted (yank only)
- whether `--squash` will fold unpushed commits (and how many)

If they have not already approved shipping, ask once and wait.

### 3. Promote package CHANGELOGs and the Rust crate version (required)

`scripts/release.sh` refuses a real release unless **every** `packages/*/CHANGELOG.md` has exactly one `## [Unreleased]` and a `## [X.Y.Z] - YYYY-MM-DD` section for the new tag (no leading `v`). See `docs/versioning.md` → "CHANGELOG ↔ tag handoff".

For each of the five package CHANGELOGs:

1. Move the `## [Unreleased]` bullets into a new `## [X.Y.Z] - YYYY-MM-DD` section directly below it (today's date).
2. If the package has no entries, write `No changes.` under the new section — every package gets one (lockstep tags).
3. Leave one empty `## [Unreleased]` on top.

Then set the Rust crate's version to the tag without its `v`. `scripts/release.sh` also refuses a real release when `packages/laravel-capabilities-rust/Cargo.toml` or its `Cargo.lock` says another version:

1. In `packages/laravel-capabilities-rust/Cargo.toml`, set the `[package]` `version = "X.Y.Z"`.
2. Refresh its lockfile entry: `cargo update -p laravel-capabilities --offline` in `packages/laravel-capabilities-rust`.

The CHANGELOGs, `Cargo.toml` and `Cargo.lock` go in the same promotion commit. Then commit (`docs: promote CHANGELOGs for vX.Y.Z`) and push `main`, so HEAD == `origin/main` before the script runs (or let `--squash` fold the promotion into the release commit). `./scripts/release.sh --dry-run` warns about any CHANGELOG or crate version that is not ready.

### 4. Run the release script

Always invoke the in-repo script:

```bash
# Dry-run (gates only):
./scripts/release.sh --dry-run [patch|minor|major|vX.Y.Z]
# optional dry-run-only: --skip-php --skip-cli --skip-rust

# After confirmation — CHANGELOG promotion already pushed:
./scripts/release.sh --yes patch

# Or fold the unpushed promotion commit(s) into one release commit:
./scripts/release.sh --yes --squash -m "Release v0.6.0" minor
```

### 5. Report

On success:

```
Released vX.Y.Z
  commit: <short-sha>
  push:   tag (+ branch if --squash)
  crates.io: laravel-capabilities X.Y.Z
  next:   Actions split-packages → package remotes + CLI Releases
```

On gate failure: paste failing output, stop, do not tag.

### 6. Optional follow-ups (do not block)

- Watch GitHub Actions: Tests + Split packages.
- Confirm `rawphp/capabilities-cli` Releases has assets after tag mirror.
- Packagist remains a **human** checklist (`docs/versioning.md`) — do not claim Packagist publish from this command.

## Quality gates

**Do not duplicate gate commands here.** Authoritative:

```bash
./scripts/release.sh --help
./scripts/release.sh --dry-run
bash scripts/lib/test-release.sh   # ship-path self-test (no full suite)
```

CI parity: `.github/workflows/tests.yml` runs the same gates, except `cargo publish --dry-run --locked` (the crates.io package check), which only `scripts/release.sh` runs.

## Out of scope

- Packagist submit / webhooks (human — `docs/versioning.md`).
- Child-repo branch protection / deploy keys.
- Platform code-signing secrets for CLI (optional soft path).
