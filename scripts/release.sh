#!/usr/bin/env bash
# Laravel Capabilities monorepo release: quality gates → annotated tag → push.
#
# Source of truth for day-to-day work is this monorepo. Publication path:
#   monorepo tag v*  →  .github/workflows/split-packages.yml
#     → mirrors packages/* to public remotes (core, messaging, AI, CLI, Rust crate)
#     → capabilities-cli package-owned GoReleaser builds GitHub Release binaries
#   then this script publishes the Rust crate laravel-capabilities to crates.io
#
# This script never force-pushes. Real releases require HEAD == origin/$BRANCH
# (unless --squash folds an unpushed stack and pushes it as a fast-forward). Tag
# push alone is enough to trigger split; branch tip should still match the tag.
#
# Usage:
#   scripts/release.sh [--dry-run] [--yes] [--skip-php] [--skip-cli] [--skip-rust]
#                      [--allow-empty-range] [--squash] [-m|--message MSG]
#                      [patch|minor|major|vX.Y.Z]
#
# Defaults: bump patch from the max of local+origin vX.Y.Z tags (or first-release
# table if none: patch/minor → v0.1.0, major → v1.0.0).
#
# Flow:
#   preflight (main/master + clean + fetch tags/branch + HEAD/origin rules) →
#   version resolve → CHANGELOG readiness (every package has ## [X.Y.Z]) →
#   Rust crate version (Cargo.toml + Cargo.lock say X.Y.Z) →
#   plan (commits-since / empty-range refuse) →
#   crates.io credential (real releases) →
#   (confirm if interactive) → optional --squash (soft-reset + fast-forward push) →
#   gates → porcelain re-check → tag → push tag (and branch if not already equal) →
#   cargo publish --locked (crates.io)
# Dry-run stops after gates (no squash rewrite, no tag/push, no publish). Confirm is never
# after gates. Real releases hard-fail if origin/$BRANCH is missing after fetch
# (dry-run may warn). Empty range (prior tag + 0 commits since) hard-fails
# unless --allow-empty-range. If tag push fails after create, the local tag is
# deleted so re-run is clean.
#
# crates.io: a real release refuses before the confirm and the --squash push when
# CARGO_REGISTRY_TOKEN is not set and ${CARGO_HOME:-$HOME/.cargo}/credentials.toml does
# not exist (run cargo login). It warns, without refusing, when CARGO_REGISTRY_TOKEN is
# set but empty, or when it is unset and credentials.toml has no [registry] token. The
# check proves a credential is configured, not that it is valid. After the tag push it
# runs cargo publish --locked in packages/laravel-capabilities-rust. A crates.io version
# can never be deleted, so the script prints the rerun command (pinned to the tag) before
# publishing, and a failed publish exits non-zero with the tag left pushed; it never
# deletes or moves the tag.
#
# --squash: collapse the commits not yet on origin (origin/$BRANCH..HEAD, e.g.
# the CHANGELOG promotion commit) into one clean commit (default message
# "Release $NEW_TAG", override with -m/--message), then git push origin $BRANCH
# as a fast-forward. It never rewrites history already on origin: with nothing
# unpushed, or no origin/$BRANCH, --squash refuses.
# The version bump starts from the global max tag, so a hotfix tag cut off this
# branch is never re-used, but it is never the commit-range base either.
#
# Quality gates (when not skipped; skip flags are dry-run only):
#   1. composer format:test   (Pint)
#   2. composer analyse       (PHPStan, phpstan.neon)
#   3. composer test          (Pest core + messaging + AI)
#   4. gofmt -l               (Go format, under packages/capabilities-cli)
#   5. composer test:cli      (go test ./... under packages/capabilities-cli)
#   Rust, in packages/laravel-capabilities-rust (the CI Rust job's commands, in order):
#   6. cargo fmt --check
#   7. cargo clippy --all-targets -- -D warnings
#      cargo clippy --all-targets --features mysql,postgres,sqlite -- -D warnings
#   8. cargo test
#      cargo test --features mysql,postgres,sqlite
#   9. cargo llvm-cov --features mysql,postgres,sqlite
#        --ignore-filename-regex 'src/laravel_db\.rs' --fail-under-lines 95
#      (coverage floor; the allowlist holds the one file CI excludes)
#  10. cargo publish --dry-run --locked   (crates.io package check; release.sh only, not
#      the CI Rust job; --skip-rust skips it)
#   After the tag push (real releases only): cargo publish --locked in
#   packages/laravel-capabilities-rust (publishes laravel-capabilities to crates.io).
#   Rust preflight: refused before the confirm, the --squash push and any gate unless rustc is
#   the toolchain the CI Rust job pins
#   (tests/ui/*.stderr records that compiler's exact diagnostics).
#
# Matches CI: .github/workflows/tests.yml (split is blocked until these are green).

set -euo pipefail

DRY_RUN=0
ASSUME_YES=0
SKIP_PHP=0
SKIP_CLI=0
SKIP_RUST=0
ALLOW_EMPTY_RANGE=0
SQUASH=0
SQUASH_MESSAGE=""
BUMP="patch"

usage() {
  cat <<'EOF'
Usage: scripts/release.sh [options] [patch|minor|major|vX.Y.Z]

Quality-gate a Laravel Capabilities monorepo release, create an annotated
semver tag, and push the tag to origin (triggers package split + CLI release).
With --squash, first folds the commits not yet on origin into one clean
commit and pushes the branch (fast-forward). Never force-pushes.

Options:
  --dry-run            Run preflight + gates; print the tag that would be created
                       (no squash rewrite, no tag, no push, no crates.io publish,
                       no confirm prompt, no crates.io credential check)
  --yes                Skip the interactive confirmation prompt (agent / CI path)
  --skip-php           Skip PHP gates (Pint, PHPStan, Pest) — ONLY with --dry-run
  --skip-cli           Skip composer test:cli — ONLY with --dry-run
  --skip-rust          Skip the Rust crate's cargo gates and the publish dry run —
                       ONLY with --dry-run
  --allow-empty-range  Allow release when a prior tag exists and HEAD has zero
                       commits since that tag (default: hard refuse empty range)
  --squash             Fold origin/<branch>..HEAD (unpushed commits only) into
                       one clean commit, then git push origin <branch> before
                       gates. Refuses when nothing is unpushed: history already
                       on origin is never rewritten.
  -m, --message MSG    Commit message for --squash (default: "Release <tag>")
  -h, --help           Show this help

Quality gates (every real release; skip flags are dry-run only):
  1. composer format:test   (Pint)
  2. composer analyse       (PHPStan)
  3. composer test          (Pest core + messaging + AI)
  4. gofmt -l               (Go format, packages/capabilities-cli)
  5. composer test:cli      (go test ./...)
  Rust, in packages/laravel-capabilities-rust (same as the CI Rust job):
  6. cargo fmt --check
  7. cargo clippy --all-targets -- -D warnings
     cargo clippy --all-targets --features mysql,postgres,sqlite -- -D warnings
  8. cargo test
     cargo test --features mysql,postgres,sqlite
  9. cargo llvm-cov --features mysql,postgres,sqlite
       --ignore-filename-regex 'src/laravel_db\.rs' --fail-under-lines 95
     (needs the rustc the CI Rust job pins in .github/workflows/tests.yml,
      cargo-llvm-cov + the llvm-tools-preview rustup component)
 10. cargo publish --dry-run --locked   (crates.io package check; release.sh only,
     not in the CI Rust job; --skip-rust skips it)
  After the tag push (real releases only):
     cargo publish --locked in packages/laravel-capabilities-rust
     (publishes laravel-capabilities X.Y.Z to crates.io; cannot be deleted)

crates.io (real releases only):
  Before the confirm: refuses when CARGO_REGISTRY_TOKEN is not set and
  ${CARGO_HOME:-$HOME/.cargo}/credentials.toml does not exist (run cargo login).
  Warns, without refusing, when CARGO_REGISTRY_TOKEN is set but empty, or when it
  is unset and credentials.toml has no [registry] token. This proves a credential
  is configured, not that it is valid or owns the crate.
  Before publishing it prints the rerun command, pinned to the tag. A failed publish
  exits non-zero with the tag already pushed; the tag is never deleted or moved.

Version argument:
  patch (default)  v0.1.0 → v0.1.1  (first release: v0.1.0)
  minor            v0.1.0 → v0.2.0  (first release: v0.1.0)
  major            v0.1.0 → v1.0.0  (first release: v1.0.0)
  vX.Y.Z           explicit tag — must be strictly greater than latest when
                   a latest tag exists (hard refuse; no override)

Examples:
  scripts/release.sh --dry-run
  scripts/release.sh --dry-run --skip-php --skip-cli --skip-rust
  scripts/release.sh minor
  scripts/release.sh --yes v0.1.0
  scripts/release.sh --yes patch
  scripts/release.sh --yes --squash -m "Release v0.6.0" minor   # fold unpushed stack
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    --yes|-y) ASSUME_YES=1; shift ;;
    --skip-php) SKIP_PHP=1; shift ;;
    --skip-cli) SKIP_CLI=1; shift ;;
    --skip-rust) SKIP_RUST=1; shift ;;
    --allow-empty-range) ALLOW_EMPTY_RANGE=1; shift ;;
    --squash) SQUASH=1; shift ;;
    -m|--message)
      if [[ $# -lt 2 || -z "${2:-}" ]]; then
        echo "error: $1 requires a non-empty message" >&2
        usage >&2
        exit 2
      fi
      SQUASH_MESSAGE="$2"
      shift 2
      ;;
    -h|--help) usage; exit 0 ;;
    patch|minor|major) BUMP="$1"; shift ;;
    v[0-9]*.[0-9]*.[0-9]*)
      if [[ ! "$1" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "error: invalid version argument: $1 (expected patch|minor|major|vX.Y.Z)" >&2
        usage >&2
        exit 2
      fi
      BUMP="$1"
      shift
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -n "$SQUASH_MESSAGE" && "$SQUASH" -eq 0 ]]; then
  echo "error: -m/--message requires --squash" >&2
  exit 2
fi

# Skip flags are dry-run convenience only. Real releases always run all gates.
if [[ "$SKIP_PHP" -eq 1 && "$DRY_RUN" -eq 0 ]]; then
  echo "error: --skip-php is only allowed with --dry-run (real releases must run PHP gates)" >&2
  exit 1
fi
if [[ "$SKIP_CLI" -eq 1 && "$DRY_RUN" -eq 0 ]]; then
  echo "error: --skip-cli is only allowed with --dry-run (real releases must run CLI gates)" >&2
  exit 1
fi
if [[ "$SKIP_RUST" -eq 1 && "$DRY_RUN" -eq 0 ]]; then
  echo "error: --skip-rust is only allowed with --dry-run (real releases must run Rust gates)" >&2
  exit 1
fi

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [[ -z "$ROOT" ]]; then
  echo "error: not inside a git repository" >&2
  exit 1
fi
cd "$ROOT"
CRATE_DIR="$ROOT/packages/laravel-capabilities-rust"

log() { printf '==> %s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

# --- preflight ----------------------------------------------------------------

log "Preflight"
BRANCH="$(git rev-parse --abbrev-ref HEAD)"
if [[ "$BRANCH" != "main" && "$BRANCH" != "master" ]]; then
  fail "release from main/master only (current branch: $BRANCH)"
fi

if [[ -n "$(git status --porcelain)" ]]; then
  git status --short
  fail "working tree is dirty — commit or stash before releasing"
fi

log "Fetching tags and branch tip from origin"
if ! git fetch origin --tags --quiet; then
  fail "git fetch origin --tags failed — cannot resolve latest version safely"
fi
git fetch origin "$BRANCH" --quiet 2>/dev/null || true

HEAD_SHA="$(git rev-parse HEAD)"
HEAD_SHORT="$(git rev-parse --short HEAD)"
log "HEAD $HEAD_SHORT on $BRANCH"

# Without --squash, HEAD must already equal origin/$BRANCH so the tagged commit
# is what package remotes / consumers see after split. With --squash, the
# unpushed stack is folded and pushed (fast-forward) so the tip matches.
if git rev-parse --verify "origin/$BRANCH" >/dev/null 2>&1; then
  ORIGIN_SHA="$(git rev-parse "origin/$BRANCH")"
  if [[ "$ORIGIN_SHA" != "$HEAD_SHA" ]]; then
    if git merge-base --is-ancestor "$HEAD_SHA" "origin/$BRANCH"; then
      fail "HEAD ($HEAD_SHORT) is behind origin/$BRANCH — checkout latest or pick the tip to tag"
    fi
    if git merge-base --is-ancestor "origin/$BRANCH" "$HEAD_SHA"; then
      if [[ "$SQUASH" -eq 1 ]]; then
        git log --oneline "origin/$BRANCH..HEAD" | head -10
        log "HEAD is ahead of origin/$BRANCH — --squash will fold these into one commit and push"
      else
        git log --oneline "origin/$BRANCH..HEAD" | head -10
        fail "HEAD is ahead of origin/$BRANCH — push the branch first (or re-run with --squash)"
      fi
    else
      fail "HEAD is not on origin/$BRANCH — cannot safely release"
    fi
  else
    log "origin/$BRANCH is at $HEAD_SHORT (branch tip matches tag base)"
  fi
else
  if [[ "$DRY_RUN" -eq 0 ]]; then
    fail "origin/$BRANCH not found after fetch — push the branch before a real release (or use --dry-run)"
  fi
  log "warning: origin/$BRANCH not found locally after fetch — ensure the branch is pushed before tagging"
fi

# --- version ------------------------------------------------------------------

# Max of local and origin strict vX.Y.Z tags (after successful fetch). Empty if none.
latest_tag() {
  local local_tag remote_tag
  local_tag="$(git tag -l 'v[0-9]*.[0-9]*.[0-9]*' \
    | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' \
    | sort -V \
    | tail -1 || true)"
  remote_tag="$(git ls-remote --tags --refs origin 'v*' 2>/dev/null \
    | awk '{print $2}' \
    | sed 's#refs/tags/##' \
    | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' \
    | sort -V \
    | tail -1 || true)"

  if [[ -z "$local_tag" && -z "$remote_tag" ]]; then
    printf ''
    return
  fi
  if [[ -z "$local_tag" ]]; then
    printf '%s' "$remote_tag"
    return
  fi
  if [[ -z "$remote_tag" ]]; then
    printf '%s' "$local_tag"
    return
  fi
  printf '%s\n%s\n' "$local_tag" "$remote_tag" | sort -V | tail -1
}

next_version() {
  local current="$1" kind="$2"
  if [[ "$kind" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    printf '%s' "$kind"
    return
  fi

  if [[ -z "$current" ]]; then
    case "$kind" in
      major) printf 'v1.0.0' ;;
      minor) printf 'v0.1.0' ;;
      patch) printf 'v0.1.0' ;;
      *) fail "unknown bump: $kind" ;;
    esac
    return
  fi

  if [[ ! "$current" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    fail "latest tag is not strict vX.Y.Z: $current (cannot bump safely)"
  fi

  local major minor patch
  IFS=. read -r major minor patch <<<"${current#v}"
  case "$kind" in
    major) major=$((major + 1)); minor=0; patch=0 ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    patch) patch=$((patch + 1)) ;;
    *) fail "unknown bump: $kind" ;;
  esac
  printf 'v%s.%s.%s' "$major" "$minor" "$patch"
}

# Max strict vX.Y.Z tag reachable from HEAD. Empty if none. Commit-range base:
# a tag cut on another branch (hotfix) is not in HEAD's history.
reachable_tag() {
  git tag --merged HEAD -l 'v[0-9]*.[0-9]*.[0-9]*' \
    | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' \
    | sort -V \
    | tail -1 || true
}

# True (exit 0) when $1 is strictly greater than $2 (vX.Y.Z form).
version_strictly_greater() {
  local candidate="$1" base="$2"
  if [[ "$candidate" == "$base" ]]; then
    return 1
  fi
  local higher
  higher="$(printf '%s\n%s\n' "$base" "$candidate" | sort -V | tail -1)"
  [[ "$higher" == "$candidate" ]]
}

# Squash base for branch $1: origin/$1, so --squash folds only commits not yet
# on origin and the result fast-forwards it. Refuses (exit 1, reason on stderr)
# when origin/$1 is missing or HEAD has nothing unpushed: pushed history, such
# as PR merges other branches build on, is never rewritten.
squash_base() {
  local branch="$1"
  if ! git rev-parse --verify -q "origin/$branch" >/dev/null; then
    printf 'error: --squash needs origin/%s (it folds only commits not yet pushed there)\n' "$branch" >&2
    return 1
  fi
  if [[ "$(git rev-list --count "origin/$branch..HEAD")" -eq 0 ]]; then
    printf 'error: --squash: no commits ahead of origin/%s. It never rewrites history already on origin; release without --squash\n' "$branch" >&2
    return 1
  fi
  printf 'origin/%s' "$branch"
}

# Print one line per package CHANGELOG that is not ready for tag $2 (X.Y.Z, no "v"):
# exactly one "## [Unreleased]" and a "## [X.Y.Z]" section (use "No changes." when
# a package has none). Empty output means ready. Root is $1.
changelog_problems() {
  local root="$1" version="$2" file rel count
  for file in "$root"/packages/*/CHANGELOG.md; do
    [[ -f "$file" ]] || continue
    rel="${file#"$root"/}"
    count="$(grep -c '^## \[Unreleased\]' "$file" || true)"
    if [[ "$count" -ne 1 ]]; then
      printf '%s: %s [Unreleased] sections (expected 1)\n' "$rel" "$count"
    fi
    if ! awk -v h="## [${version}]" 'index($0, h) == 1 { found = 1 } END { exit !found }' "$file"; then
      printf '%s: no ## [%s] section\n' "$rel" "$version"
    fi
  done
}

# Print one line per Rust crate file whose version is not tag $2 (X.Y.Z, no "v"):
# the [package] version in packages/laravel-capabilities-rust/Cargo.toml, and the
# crate's own laravel-capabilities entry in its Cargo.lock. The crate version
# follows the lockstep monorepo tag. Empty output means ready. Root is $1.
crate_version_problems() {
  local root="$1" version="$2" rel="packages/laravel-capabilities-rust" found
  found="$(awk '
    /^[[:space:]]*\[/ { section = $0; gsub(/[[:space:]]/, "", section); next }
    section == "[package]" && /^[[:space:]]*version[[:space:]]*=/ {
      v = $0; sub(/^[^=]*=[[:space:]]*"/, "", v); sub(/".*$/, "", v); print v; exit
    }
  ' "$root/$rel/Cargo.toml" 2>/dev/null || true)"
  if [[ -z "$found" ]]; then
    printf '%s/Cargo.toml: no [package] version (expected %s)\n' "$rel" "$version"
  elif [[ "$found" != "$version" ]]; then
    printf '%s/Cargo.toml: [package] version is %s (expected %s)\n' "$rel" "$found" "$version"
  fi
  found="$(awk '
    /^\[\[package\]\]/ { name = ""; next }
    /^name = / { name = $0; sub(/^name = "/, "", name); sub(/"$/, "", name); next }
    name == "laravel-capabilities" && /^version = / {
      v = $0; sub(/^version = "/, "", v); sub(/"$/, "", v); print v; exit
    }
  ' "$root/$rel/Cargo.lock" 2>/dev/null || true)"
  if [[ -z "$found" ]]; then
    printf '%s/Cargo.lock: no laravel-capabilities entry (expected %s)\n' "$rel" "$version"
  elif [[ "$found" != "$version" ]]; then
    printf '%s/Cargo.lock: laravel-capabilities version is %s (expected %s)\n' "$rel" "$found" "$version"
  fi
}

CURRENT_TAG="$(latest_tag)"
if [[ -z "$CURRENT_TAG" ]]; then
  log "No existing v* tags — first release"
else
  log "Latest tag (local+origin max): $CURRENT_TAG"
fi

RANGE_TAG="$(reachable_tag)"
if [[ -n "$CURRENT_TAG" && "$RANGE_TAG" != "$CURRENT_TAG" ]]; then
  log "Latest tag reachable from HEAD: ${RANGE_TAG:-none} (commit range base)"
fi

NEW_TAG="$(next_version "$CURRENT_TAG" "$BUMP")"
[[ "$NEW_TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "invalid version: $NEW_TAG"

if [[ "$BUMP" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] && [[ -n "$CURRENT_TAG" ]]; then
  if ! version_strictly_greater "$NEW_TAG" "$CURRENT_TAG"; then
    fail "explicit tag $NEW_TAG is not strictly greater than latest $CURRENT_TAG (hard refuse; pick a higher version)"
  fi
fi

if git rev-parse -q --verify "refs/tags/$NEW_TAG" >/dev/null; then
  fail "tag already exists locally: $NEW_TAG"
fi
if git ls-remote --tags --refs origin "refs/tags/$NEW_TAG" 2>/dev/null | grep -q .; then
  fail "tag already exists on origin: $NEW_TAG"
fi

# Every package CHANGELOG must carry a dated section for this tag (docs/versioning.md
# "CHANGELOG ↔ tag handoff"). Promote [Unreleased] and push before releasing.
CHANGELOG_PROBLEMS="$(changelog_problems "$ROOT" "${NEW_TAG#v}")"
if [[ -n "$CHANGELOG_PROBLEMS" ]]; then
  printf '%s\n' "$CHANGELOG_PROBLEMS" | sed 's/^/  /' >&2
  if [[ "$DRY_RUN" -eq 0 ]]; then
    fail "package CHANGELOGs not ready for $NEW_TAG — add a ## [${NEW_TAG#v}] - YYYY-MM-DD section to each (promote [Unreleased], or \"No changes.\")"
  fi
  log "warning: package CHANGELOGs not ready for $NEW_TAG (a real release would refuse)"
fi

# The Rust crate's version follows the tag (docs/versioning.md). Set it and refresh
# the lockfile entry in the same promotion commit as the CHANGELOGs.
CRATE_VERSION_PROBLEMS="$(crate_version_problems "$ROOT" "${NEW_TAG#v}")"
if [[ -n "$CRATE_VERSION_PROBLEMS" ]]; then
  printf '%s\n' "$CRATE_VERSION_PROBLEMS" | sed 's/^/  /' >&2
  if [[ "$DRY_RUN" -eq 0 ]]; then
    fail "Rust crate version not ready for $NEW_TAG — set version = \"${NEW_TAG#v}\" in packages/laravel-capabilities-rust/Cargo.toml and the laravel-capabilities entry in packages/laravel-capabilities-rust/Cargo.lock to ${NEW_TAG#v} (cargo update -p laravel-capabilities --offline in the crate dir)"
  fi
  log "warning: Rust crate version not ready for $NEW_TAG (a real release would refuse)"
fi

# --- plan (before confirm / gates) --------------------------------------------

if [[ "$SQUASH" -eq 1 && -z "$SQUASH_MESSAGE" ]]; then
  SQUASH_MESSAGE="Release $NEW_TAG"
fi

SQUASH_BASE=""
if [[ "$SQUASH" -eq 1 ]]; then
  SQUASH_BASE="$(squash_base "$BRANCH")" || exit 1
fi

log "Release plan"
printf '  tag:     %s\n' "$NEW_TAG"
printf '  from:    %s\n' "${CURRENT_TAG:-none (first release)}"
printf '  commit:  %s (%s)\n' "$HEAD_SHORT" "$HEAD_SHA"
printf '  branch:  %s\n' "$BRANCH"
if [[ "$SQUASH" -eq 1 ]]; then
  printf '  remote:  origin (squash: push branch fast-forward, then tag)\n'
else
  printf '  remote:  origin (tag only — no branch push)\n'
fi
printf '  dry-run: %s\n' "$([[ "$DRY_RUN" -eq 1 ]] && echo yes || echo no)"
printf '  squash:  %s\n' "$([[ "$SQUASH" -eq 1 ]] && echo yes || echo no)"
if [[ "$SQUASH" -eq 1 ]]; then
  printf '  squash base:    %s\n' "$SQUASH_BASE"
  printf '  squash message: %s\n' "$SQUASH_MESSAGE"
fi
printf '  gates:\n'
if [[ "$SKIP_PHP" -eq 0 ]]; then
  printf '    - php: composer format:test + analyse + test (Pint, PHPStan, Pest core + messaging + AI)\n'
else
  printf '    - php: SKIPPED (--skip-php, dry-run only)\n'
fi
if [[ "$SKIP_CLI" -eq 0 ]]; then
  printf '    - cli: gofmt -l + composer test:cli (go test ./...)\n'
else
  printf '    - cli: SKIPPED (--skip-cli, dry-run only)\n'
fi
if [[ "$SKIP_RUST" -eq 0 ]]; then
  printf '    - rust: cargo fmt --check + clippy + test (each plain and --features mysql,postgres,sqlite) + llvm-cov --features mysql,postgres,sqlite --fail-under-lines 95\n'
else
  printf '    - rust: SKIPPED (--skip-rust, dry-run only)\n'
fi
printf '    - crates.io: %s\n' "$([[ "$SKIP_RUST" -eq 0 ]] && echo 'cargo publish --dry-run --locked' || echo 'SKIPPED (--skip-rust, dry-run only)')"
printf '  after tag: split-packages.yml → package remotes + CLI GitHub Release\n'
printf '  after tag push: cargo publish --locked → crates.io laravel-capabilities %s%s\n' "${NEW_TAG#v}" \
  "$([[ "$DRY_RUN" -eq 1 ]] && echo ' (not on --dry-run)' || true)"

commit_count=0
RANGE_BASE="${RANGE_TAG:-}"
if [[ -n "$RANGE_BASE" ]]; then
  commit_count="$(git rev-list --count "${RANGE_BASE}..HEAD" 2>/dev/null || echo 0)"
  printf '  commits since %s:\n' "$RANGE_BASE"
  local_log="$(git log --oneline "${RANGE_BASE}..HEAD" 2>/dev/null || true)"
  if [[ -z "$local_log" ]]; then
    printf '    (none — HEAD is at or behind %s)\n' "$RANGE_BASE"
  else
    # sed -n '1,40…' (not head|sed): under set -o pipefail, head closes after 40
    # lines and printf gets SIGPIPE → exit 141, aborting the release before gates.
    printf '%s\n' "$local_log" | sed -n '1,40s/^/    /p'
    if [[ "${commit_count}" -gt 40 ]]; then
      printf '    … (%s total)\n' "$commit_count"
    fi
  fi
  if [[ "${commit_count}" -eq 0 && "$ALLOW_EMPTY_RANGE" -eq 0 ]]; then
    fail "empty range: zero commits since ${RANGE_BASE} — refuse release (pass --allow-empty-range to override)"
  fi
else
  printf '  commits: no prior tag — recent history:\n'
  git log --oneline -20 | sed 's/^/    /' || true
fi

# Preflight already refused a HEAD that is behind or diverged from origin, so
# SQUASH_BASE (origin/$BRANCH) is an ancestor of HEAD here.
if [[ "$SQUASH" -eq 1 ]]; then
  commit_count="$(git rev-list --count "${SQUASH_BASE}..HEAD")"
  printf '  unpushed commits to fold (%s..HEAD): %s\n' "$SQUASH_BASE" "$commit_count"
fi

# --- Rust toolchain preflight (before the confirm, the squash push and any gate) ---

# Checks that cost nothing and refuse often (an exact rustc pin) run here, so a
# refusal never lands after --squash has pushed the branch.
rust_preflight() {
  if ! command -v cargo >/dev/null; then
    fail "cargo not found on PATH (required for laravel-capabilities-rust gates)"
  fi
  if [[ ! -d "$CRATE_DIR" ]]; then
    fail "packages/laravel-capabilities-rust missing"
  fi
  # CI pins rustc because tests/ui/*.stderr records its exact diagnostics, so
  # another compiler can fail (or pass) what CI would not. Read the pin from the
  # workflow rather than copying it here.
  local ci_toolchain rustc_version
  ci_toolchain="$(awk '
    /^  rust:/ { in_job = 1; next }
    in_job && /^  [A-Za-z0-9_-]+:/ { exit }
    in_job && /^ *toolchain:/ { gsub(/["\047]/, "", $2); print $2; exit }
  ' "$ROOT/.github/workflows/tests.yml" 2>/dev/null || true)"
  if [[ -z "$ci_toolchain" ]]; then
    fail "no pinned toolchain in the CI Rust job (.github/workflows/tests.yml, rust: toolchain:)"
  fi
  rustc_version="$(cd "$CRATE_DIR" && rustc --version 2>/dev/null | awk '{ print $2 }' || true)"
  if [[ "$rustc_version" != "$ci_toolchain" ]]; then
    fail "rustc ${rustc_version:-(not found)} does not match the CI Rust job's toolchain $ci_toolchain (run: rustup toolchain install $ci_toolchain --component rustfmt,clippy,llvm-tools-preview && rustup override set $ci_toolchain, in packages/laravel-capabilities-rust)"
  fi
  if ! (cd "$CRATE_DIR" && cargo llvm-cov --version >/dev/null 2>&1); then
    fail "cargo llvm-cov not available (install cargo-llvm-cov and the llvm-tools-preview rustup component)"
  fi
}

if [[ "$SKIP_RUST" -eq 0 ]]; then
  rust_preflight
fi

# --- crates.io credential (real releases; before the confirm and the --squash push) ---

# The publish after the tag push needs a credential. Without one the tag would be
# pushed and the crate left unpublished, so a real release refuses when neither
# CARGO_REGISTRY_TOKEN is set nor the credentials file exists. That proves a
# credential is configured, not that it is valid or owns the crate.
CARGO_CREDENTIALS="${CARGO_HOME:-${HOME:-}/.cargo}/credentials.toml"

crates_io_credential_present() {
  [[ -n "${CARGO_REGISTRY_TOKEN+set}" ]] || [[ -e "$CARGO_CREDENTIALS" ]]
}

# Exit 0 when file $1 has a non-empty token in its [registry] table (crates.io).
crates_io_token_in() {
  [[ -f "$1" ]] && awk '
    /^[[:space:]]*\[/ { in_registry = ($0 ~ /^[[:space:]]*\[registry\][[:space:]]*(#.*)?$/); next }
    in_registry && /^[[:space:]]*token[[:space:]]*=[[:space:]]*("[^"]+"|'"'"'[^'"'"']+'"'"')/ { found = 1 }
    END { exit !found }
  ' "$1"
}

if [[ "$DRY_RUN" -eq 0 ]] && ! crates_io_credential_present; then
  fail "no crates.io credential: CARGO_REGISTRY_TOKEN is not set and $CARGO_CREDENTIALS does not exist — run cargo login (a real release publishes laravel-capabilities ${NEW_TAG#v} to crates.io after the tag push)"
fi

# A credential that is configured but looks unusable is a warning, not a refusal:
# cargo may still get a token from a credential provider such as a keychain.
if [[ "$DRY_RUN" -eq 0 ]]; then
  if [[ -n "${CARGO_REGISTRY_TOKEN+set}" && -z "$CARGO_REGISTRY_TOKEN" ]]; then
    log "warning: CARGO_REGISTRY_TOKEN is set but empty — cargo publish after the tag push will fail unless cargo finds a crates.io token elsewhere"
  elif [[ -z "${CARGO_REGISTRY_TOKEN+set}" ]] && ! crates_io_token_in "$CARGO_CREDENTIALS"; then
    log "warning: $CARGO_CREDENTIALS has no [registry] token — cargo publish after the tag push will fail unless cargo gets a crates.io token from a credential provider (run cargo login)"
  fi
fi

# --- confirm (interactive, before gates; never for dry-run / --yes) -----------

if [[ "$DRY_RUN" -eq 0 && "$ASSUME_YES" -eq 0 ]]; then
  cat <<EOF

About to run quality gates and release:
  tag:    $NEW_TAG
  commit: $HEAD_SHA ($HEAD_SHORT)
  branch: $BRANCH
  remote: origin (tag → package split + CLI release)
  crates.io: cargo publish --locked laravel-capabilities ${NEW_TAG#v} after the tag push (cannot be deleted)
EOF
  if [[ "$SQUASH" -eq 1 ]]; then
    cat <<EOF
  squash: YES — soft-reset ${SQUASH_BASE}..HEAD (${commit_count} commits) into one commit
  message: $SQUASH_MESSAGE
  branch push: git push origin $BRANCH (fast-forward; pushed history untouched)

EOF
  else
    printf '\n'
  fi
  read -r -p "Proceed with gates and create/push $NEW_TAG? [y/N] " reply
  case "$reply" in
    y|Y|yes|YES) ;;
    *) fail "aborted" ;;
  esac
fi

# --- optional squash (before gates; tree unchanged, unpushed commits folded) ---

if [[ "$SQUASH" -eq 1 ]]; then
  if [[ "$DRY_RUN" -eq 1 ]]; then
    log "Dry-run: would squash ${commit_count} commit(s) since $SQUASH_BASE into one commit"
    printf '  message: %s\n' "$SQUASH_MESSAGE"
    printf '  then:    git push origin %s (fast-forward)\n' "$BRANCH"
  else
    if [[ "${commit_count}" -eq 1 ]]; then
      log "Squash: rewording single commit since $SQUASH_BASE"
    else
      log "Squash: collapsing ${commit_count} commits since $SQUASH_BASE into one"
    fi
    PRE_SQUASH_SHA="$HEAD_SHA"
    git reset --soft "$SQUASH_BASE"
    if git diff --cached --quiet; then
      fail "--squash produced an empty index after reset to $SQUASH_BASE — nothing to commit (restore with: git reset --hard $PRE_SQUASH_SHA)"
    fi
    git commit -m "$SQUASH_MESSAGE"
    HEAD_SHA="$(git rev-parse HEAD)"
    HEAD_SHORT="$(git rev-parse --short HEAD)"
    log "Squashed tip $HEAD_SHORT — push origin/$BRANCH (fast-forward)"
    if ! git push origin "refs/heads/$BRANCH"; then
      fail "git push origin $BRANCH failed (origin moved?) — local squash commit is $HEAD_SHORT; restore the original stack with: git reset --hard $PRE_SQUASH_SHA"
    fi
    git fetch origin "$BRANCH" --quiet 2>/dev/null || true
    if git rev-parse --verify "origin/$BRANCH" >/dev/null 2>&1; then
      ORIGIN_SHA="$(git rev-parse "origin/$BRANCH")"
      if [[ "$ORIGIN_SHA" != "$HEAD_SHA" ]]; then
        fail "after squash push, HEAD ($HEAD_SHORT) != origin/$BRANCH — refuse to tag"
      fi
    fi
    log "origin/$BRANCH matches squashed tip $HEAD_SHORT"
  fi
fi

# --- quality gates ------------------------------------------------------------

run_php_gates() {
  log "PHP: composer format:test + analyse + test (Pint, PHPStan, Pest core + messaging + AI)"
  if ! command -v composer >/dev/null; then
    fail "composer not found on PATH"
  fi
  if [[ ! -x "$ROOT/vendor/bin/pest" ]]; then
    fail "vendor/bin/pest missing — run composer install at monorepo root"
  fi
  (
    cd "$ROOT"
    composer format:test
    composer analyse
    composer test
  )
}

run_cli_gates() {
  log "CLI: gofmt -l + composer test:cli (go test ./...)"
  if ! command -v go >/dev/null; then
    fail "go not found on PATH (required for capabilities-cli gates)"
  fi
  if [[ ! -d "$ROOT/packages/capabilities-cli" ]]; then
    fail "packages/capabilities-cli missing"
  fi
  local unformatted
  unformatted="$(cd "$ROOT/packages/capabilities-cli" && gofmt -l .)"
  if [[ -n "$unformatted" ]]; then
    printf '%s\n' "$unformatted" | sed 's/^/  /' >&2
    fail "gofmt: files above need formatting (run gofmt -w in packages/capabilities-cli)"
  fi
  (
    cd "$ROOT"
    composer test:cli
  )
}

run_rust_gates() {
  log "Rust: cargo fmt --check + clippy + test (each plain and --features mysql,postgres,sqlite) + llvm-cov"
  # The Rust job in .github/workflows/tests.yml, command for command and in order.
  # COVERAGE_ALLOWLIST holds exactly one file: the adapter that implements the
  # crate's Db trait on Laravel for Rust's database layer.
  (
    cd "$CRATE_DIR"
    COVERAGE_ALLOWLIST='src/laravel_db\.rs'
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo clippy --all-targets --features mysql,postgres,sqlite -- -D warnings
    cargo test
    cargo test --features mysql,postgres,sqlite
    cargo llvm-cov --features mysql,postgres,sqlite --ignore-filename-regex "$COVERAGE_ALLOWLIST" --fail-under-lines 95
  )
}

# Not part of run_rust_gates: that function is the CI Rust job's commands, one for one.
run_crate_publish_dry_run() {
  log "crates.io: cargo publish --dry-run --locked (packages and verifies the crate; uploads nothing)"
  (
    cd "$CRATE_DIR"
    cargo publish --dry-run --locked
  )
}

if [[ "$SKIP_PHP" -eq 0 ]]; then
  run_php_gates
else
  log "Skipping PHP gates (--skip-php, dry-run only)"
fi

if [[ "$SKIP_CLI" -eq 0 ]]; then
  run_cli_gates
else
  log "Skipping CLI gates (--skip-cli, dry-run only)"
fi

if [[ "$SKIP_RUST" -eq 0 ]]; then
  run_rust_gates
  run_crate_publish_dry_run
else
  log "Skipping Rust gates and the crates.io publish dry run (--skip-rust, dry-run only)"
fi

log "All quality gates passed"

# --- dry-run exit (no tag / push) ---------------------------------------------

if [[ "$DRY_RUN" -eq 1 ]]; then
  cat <<EOF

Dry run complete. Would create and push:
  tag:    $NEW_TAG
  commit: $HEAD_SHA ($HEAD_SHORT)
  branch: $BRANCH
  remote: origin (tag → split-packages + CLI GitHub Release)
  crates.io: would cargo publish --locked laravel-capabilities ${NEW_TAG#v} after the tag push
EOF
  if [[ "$SQUASH" -eq 1 ]]; then
    cat <<EOF
  squash: would soft-reset ${SQUASH_BASE}..HEAD (${commit_count} commits) → one commit
  message: $SQUASH_MESSAGE
  branch: would git push origin $BRANCH (fast-forward)
EOF
  fi
  cat <<'EOF'

Re-run without --dry-run to release.
EOF
  exit 0
fi

# --- pre-tag dirty-tree re-check ----------------------------------------------

if [[ -n "$(git status --porcelain)" ]]; then
  git status --short
  fail "working tree became dirty during gates — refuse to tag"
fi

# Ensure origin tip still matches (non-squash path may have been equal all along).
if git rev-parse --verify "origin/$BRANCH" >/dev/null 2>&1; then
  ORIGIN_SHA="$(git rev-parse "origin/$BRANCH")"
  if [[ "$ORIGIN_SHA" != "$(git rev-parse HEAD)" ]]; then
    fail "HEAD != origin/$BRANCH after gates — push the branch (or use --squash) before tagging"
  fi
fi

# --- tag + push ---------------------------------------------------------------

MESSAGE="Release $NEW_TAG

Quality gates:
  - php: composer format:test + analyse + test (Pint, PHPStan, Pest core + messaging + AI)
  - cli: gofmt -l + composer test:cli (go test ./...)
  - rust: cargo fmt --check + clippy + test (each plain and --features mysql,postgres,sqlite) + llvm-cov --features mysql,postgres,sqlite --fail-under-lines 95
  - crates.io: cargo publish --dry-run --locked
Commit: $HEAD_SHA

Triggers: monorepo tag v* → split-packages.yml → package remotes
  + capabilities-cli GoReleaser GitHub Release (when mirrored).
Then: cargo publish --locked → crates.io laravel-capabilities ${NEW_TAG#v}."

log "Creating annotated tag $NEW_TAG"
git tag -a "$NEW_TAG" -m "$MESSAGE"

log "Pushing tag to origin"
set +e
git push origin "refs/tags/$NEW_TAG"
push_rc=$?
set -e
if [[ "$push_rc" -ne 0 ]]; then
  log "Tag push failed — deleting local tag $NEW_TAG so re-run is clean"
  git tag -d "$NEW_TAG" || true
  fail "git push origin refs/tags/$NEW_TAG failed (exit $push_rc) — local tag removed"
fi

# --- crates.io publish (after the tag push; never deletes or moves the tag) ---

# The rerun command checks out the tag first, so a retry uploads the tagged tree and
# not whatever the checkout holds by then; the cd runs in a subshell, so the caller's
# shell stays where it was. It is printed before the publish starts, so a release
# killed mid-publish still says what is owed, and how to return to the branch after.
printf -v CRATE_PUBLISH_CMD 'git -C %q checkout --detach %q && (cd %q && cargo publish --locked)' \
  "$ROOT" "$NEW_TAG" "$CRATE_DIR"
printf -v CRATE_RETURN_CMD 'git -C %q checkout %q' "$ROOT" "$BRANCH"
# crates.io answers for the version only outside the crate: run inside it, cargo info
# reads the local package and prints "(from ./)".
printf -v CRATE_INFO_CMD '(cd / && cargo info laravel-capabilities@%s)' "${NEW_TAG#v}"
log "Publishing laravel-capabilities ${NEW_TAG#v} to crates.io. Tag $NEW_TAG is pushed; if this publish does not finish, rerun it from the tag, then return to $BRANCH, with:"
printf '    %s\n    %s\n' "$CRATE_PUBLISH_CMD" "$CRATE_RETURN_CMD"
set +e
(cd "$CRATE_DIR" && cargo publish --locked)
publish_rc=$?
set -e
if [[ "$publish_rc" -ne 0 ]]; then
  fail "cargo publish --locked failed (exit $publish_rc). Tag $NEW_TAG is already pushed to origin; do not delete, move or re-create it.
First check whether laravel-capabilities ${NEW_TAG#v} is already on crates.io: open https://crates.io/crates/laravel-capabilities/${NEW_TAG#v} or run $CRATE_INFO_CMD (run inside the crate, cargo info prints the local package, marked (from ./), and proves nothing). If it is there, the release is complete.
If the fix needs a change to the tagged tree, do not publish ${NEW_TAG#v}: make the next patch release instead.
Otherwise fix the cause outside the tagged tree (token, network, crates.io), then rerun the publish from the tag and return to $BRANCH with:
    $CRATE_PUBLISH_CMD
    $CRATE_RETURN_CMD"
fi

cat <<EOF

Released $NEW_TAG → origin
  commit: $HEAD_SHORT
  push:   tag $([[ "$SQUASH" -eq 1 ]] && echo "+ branch (squashed unpushed stack, fast-forward)" || echo "only")
  crates.io: laravel-capabilities ${NEW_TAG#v}

Next:
  - GitHub Actions: Tests (via split) → Split packages
  - Package remotes: rawphp/laravel-capabilities, -messaging, -ai, capabilities-cli, laravel-capabilities-rust
  - CLI binaries: rawphp/capabilities-cli Releases (GoReleaser after tag mirror)
  - Packagist: still human checklist (docs/versioning.md) — not automated here
EOF
