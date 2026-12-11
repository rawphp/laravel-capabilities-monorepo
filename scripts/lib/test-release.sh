#!/usr/bin/env bash
# test-release.sh — bash self-test for monorepo release ship-path contracts.
#
# Covers (no network, no full Pest/Go suites):
#   1. Version helpers / strict filtering
#   2. Flag matrix early exits
#   3. Empty-range / origin-missing / squash contracts (static + pure probes)
#   4. Temp git fixtures: strict tags, reachable range tag, squash base = unpushed
#      commits only (never rewrites history already on origin)
#   5. Rust gates: same cargo commands, in the same order, as the CI Rust job,
#      run before the tag; rust_preflight + run_rust_gates against a fake cargo and
#      rustc (order, stop on failure, refusals incl. a rustc other than the one CI
#      pins, all before the confirm and the --squash push)
#   6. CHANGELOG readiness and the Rust crate version (Cargo.toml [package] version and
#      its Cargo.lock entry follow the tag; a real release refuses, a dry run warns)
#   7. Every package in the split matrix ships LICENSE and a SECURITY.md naming its repo
#   8. The split and the CI rust-mirror job share scripts/mirror-package.sh
#   9. crates.io: credential refusal before the confirm, the publish dry-run gate before
#      the tag, cargo publish --locked after the tag push (stub cargo, no network)
#
# Usage:
#   bash scripts/lib/test-release.sh
#
# Exit: 0 all pass; non-zero with the failing case name on stderr.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RELEASE_SH="$ROOT/scripts/release.sh"

PASS=0
FAIL=0
FAILED_CASES=()

pass() {
  PASS=$((PASS + 1))
  printf '  PASS  %s\n' "$1"
}

fail_case() {
  FAIL=$((FAIL + 1))
  FAILED_CASES+=("$1")
  printf '  FAIL  %s — %s\n' "$1" "${2:-}" >&2
}

assert_eq() {
  local name="$1" expected="$2" actual="$3"
  if [[ "$actual" == "$expected" ]]; then
    pass "$name"
  else
    fail_case "$name" "expected='$expected' actual='$actual'"
  fi
}

assert_exit() {
  local name="$1" expected_code="$2"
  shift 2
  local actual_code=0
  set +e
  "$@" >/dev/null 2>&1
  actual_code=$?
  set -e
  if [[ "$actual_code" -eq "$expected_code" ]]; then
    pass "$name"
  else
    fail_case "$name" "expected exit $expected_code, got $actual_code"
  fi
}

extract_fn() {
  local name="$1"
  awk -v fn="$name" '
    $0 ~ "^" fn "\\(\\)" { capturing = 1 }
    capturing { print }
    capturing && /^}/ { exit }
  ' "$RELEASE_SH"
}

fail() { printf 'error: %s\n' "$*" >&2; return 1; }

# shellcheck disable=SC1090
eval "$(extract_fn next_version)"
# shellcheck disable=SC1090
eval "$(extract_fn version_strictly_greater)"

STRICT_TAG_RE='^v[0-9]+\.[0-9]+\.[0-9]+$'
filter_strict_tags() {
  grep -E "$STRICT_TAG_RE" || true
}

printf '==> release ship-path self-test\n'
printf '    root: %s\n' "$ROOT"

printf '\n-- version helpers / strict filtering --\n'

assert_eq "next_version patch v1.2.3 → v1.2.4" "v1.2.4" "$(next_version v1.2.3 patch)"
assert_eq "next_version minor v1.2.3 → v1.3.0" "v1.3.0" "$(next_version v1.2.3 minor)"
assert_eq "next_version major v1.2.3 → v2.0.0" "v2.0.0" "$(next_version v1.2.3 major)"
assert_eq "next_version patch v0.1.0 → v0.1.1" "v0.1.1" "$(next_version v0.1.0 patch)"

assert_eq "first-release patch → v0.1.0" "v0.1.0" "$(next_version '' patch)"
assert_eq "first-release minor → v0.1.0" "v0.1.0" "$(next_version '' minor)"
assert_eq "first-release major → v1.0.0" "v1.0.0" "$(next_version '' major)"

assert_eq "next_version explicit v9.8.7" "v9.8.7" "$(next_version v1.0.0 v9.8.7)"

set +e
_out="$(next_version 'v1.2.3-rc1' patch 2>/dev/null)"
_rc=$?
set -e
if [[ "$_rc" -ne 0 ]]; then
  pass "next_version refuses non-strict base v1.2.3-rc1"
else
  fail_case "next_version refuses non-strict base v1.2.3-rc1" "got '$_out' exit 0"
fi

_strict_in=$'v1.2.3\nv1.2.3-rc1\nv1.2.3.4\nv2.0.0\nv0.1.0-beta\nnot-a-tag\nv10.20.30'
_strict_out="$(printf '%s\n' "$_strict_in" | filter_strict_tags | tr '\n' ' ' | sed 's/[[:space:]]*$//')"
assert_eq "strict filter keeps only vX.Y.Z" "v1.2.3 v2.0.0 v10.20.30" "$_strict_out"

_latest="$(printf '%s\n' "$_strict_in" | filter_strict_tags | sort -V | tail -1)"
assert_eq "strict latest of mixed tags" "v10.20.30" "$_latest"

if version_strictly_greater v1.2.4 v1.2.3; then
  pass "version_strictly_greater v1.2.4 > v1.2.3"
else
  fail_case "version_strictly_greater v1.2.4 > v1.2.3" "expected true"
fi
if version_strictly_greater v1.2.3 v1.2.3; then
  fail_case "version_strictly_greater equal refuse" "expected false for equal"
else
  pass "version_strictly_greater equal refuse"
fi
if version_strictly_greater v1.2.2 v1.2.3; then
  fail_case "version_strictly_greater lower refuse" "expected false for lower"
else
  pass "version_strictly_greater lower refuse"
fi

assert_exit "CLI refuses v1.2.3-rc1" 2 bash "$RELEASE_SH" v1.2.3-rc1
assert_exit "CLI refuses v1.2.3.4" 2 bash "$RELEASE_SH" v1.2.3.4

printf '\n-- flag matrix --\n'

assert_exit "flag --help exits 0" 0 bash "$RELEASE_SH" --help
assert_exit "flag -h exits 0" 0 bash "$RELEASE_SH" -h

assert_exit "flag --skip-php without --dry-run exits non-zero" 1 \
  bash "$RELEASE_SH" --skip-php
assert_exit "flag --skip-cli without --dry-run exits non-zero" 1 \
  bash "$RELEASE_SH" --skip-cli
assert_exit "flag --skip-rust without --dry-run exits non-zero" 1 \
  bash "$RELEASE_SH" --skip-rust

set +e
_skip_rust_err="$(bash "$RELEASE_SH" --skip-rust 2>&1 >/dev/null)"
set -e
if grep -q -- 'error: --skip-rust is only allowed with --dry-run' <<<"$_skip_rust_err"; then
  pass "flag --skip-rust without --dry-run names the error"
else
  fail_case "flag --skip-rust without --dry-run names the error" "stderr='$_skip_rust_err'"
fi

assert_exit "flag unknown arg exits 2" 2 bash "$RELEASE_SH" --not-a-real-flag

if bash "$RELEASE_SH" --help 2>&1 | grep -q 'allow-empty-range'; then
  pass "help documents --allow-empty-range"
else
  fail_case "help documents --allow-empty-range" "flag missing from --help"
fi

if bash "$RELEASE_SH" --help 2>&1 | grep -q -- '--squash'; then
  pass "help documents --squash"
else
  fail_case "help documents --squash" "flag missing from --help"
fi
if bash "$RELEASE_SH" --help 2>&1 | grep -qE -- '-m, --message|--message'; then
  pass "help documents -m/--message"
else
  fail_case "help documents -m/--message" "message flag missing from --help"
fi

assert_exit "flag -m without --squash exits 2" 2 bash "$RELEASE_SH" -m "only message"

if grep -E '^[^#]*git push[^#]*(--force|-f( |$)|\+refs/)' "$RELEASE_SH" | grep -q .; then
  fail_case "release.sh never force-pushes" "$(grep -nE '^[^#]*git push[^#]*(--force|-f( |$)|\+refs/)' "$RELEASE_SH" | head -1)"
else
  pass "release.sh never force-pushes"
fi

_help="$(bash "$RELEASE_SH" --help 2>&1)"
if grep -q 'composer format:test' <<<"$_help" && grep -q 'composer analyse' <<<"$_help" \
  && grep -q 'composer test ' <<<"$_help" && grep -q 'gofmt -l' <<<"$_help" \
  && grep -q 'composer test:cli' <<<"$_help"; then
  pass "help lists the PHP and CLI quality gates"
else
  fail_case "help lists the PHP and CLI quality gates" "--help is missing a gate command"
fi

if grep -q -- '--skip-rust' <<<"$_help"; then
  pass "help documents --skip-rust"
else
  fail_case "help documents --skip-rust" "flag missing from --help"
fi

if grep -q 'cargo fmt --check' <<<"$_help" \
  && grep -q 'cargo clippy --all-targets -- -D warnings' <<<"$_help" \
  && grep -q 'cargo test' <<<"$_help" \
  && grep -q 'cargo llvm-cov' <<<"$_help" \
  && grep -q -- '--fail-under-lines 95' <<<"$_help" \
  && grep -q 'mysql,postgres,sqlite' <<<"$_help" \
  && grep -q 'laravel_db' <<<"$_help" \
  && grep -q 'rustc the CI Rust job pins' <<<"$_help"; then
  pass "help lists the Rust quality gates"
else
  fail_case "help lists the Rust quality gates" "--help is missing a cargo gate, the database features, the coverage allowlist or the pinned rustc"
fi

if sed -n '/^# Quality gates/,/^# Matches CI/p' "$RELEASE_SH" | grep -q 'cargo llvm-cov' \
  && sed -n '/^# Quality gates/,/^# Matches CI/p' "$RELEASE_SH" | grep -q 'cargo fmt --check'; then
  pass "Quality gates comment block lists the Rust gates"
else
  fail_case "Quality gates comment block lists the Rust gates" "header comment has no cargo gates"
fi

if grep -A1 '^if \[\[ "\$SKIP_RUST" -eq 0 \]\]; then' "$RELEASE_SH" | grep -q "^  printf '    - rust: cargo fmt" \
  && grep -A3 '^if \[\[ "\$SKIP_RUST" -eq 0 \]\]; then' "$RELEASE_SH" | grep -q 'rust: SKIPPED (--skip-rust, dry-run only)'; then
  pass "printed plan lists the Rust gates unless --skip-rust (then their dry-run skip)"
else
  fail_case "printed plan lists the Rust gates unless --skip-rust (then their dry-run skip)" "plan's rust line is not under SKIP_RUST -eq 0, or its skip line is missing"
fi

if grep -q 'tag only — no branch push' "$RELEASE_SH"; then
  pass "non-squash plan still tag-only branch policy"
else
  fail_case "non-squash plan still tag-only branch policy" "missing tag-only plan string"
fi

if grep -q 'composer test' "$RELEASE_SH" && grep -q 'test:cli' "$RELEASE_SH"; then
  pass "gates reference composer test + test:cli"
else
  fail_case "gates reference composer test + test:cli" "missing monorepo gate commands"
fi

if grep -q 'composer format:test' "$RELEASE_SH" && grep -q 'composer analyse' "$RELEASE_SH"; then
  pass "gates reference composer format:test + analyse (Pint + PHPStan, same as CI)"
else
  fail_case "gates reference composer format:test + analyse (Pint + PHPStan, same as CI)" "missing static gate commands"
fi

if grep -A12 '^run_cli_gates()' "$RELEASE_SH" | grep -q 'gofmt -l'; then
  pass "CLI gates run gofmt -l (same as CI go job)"
else
  fail_case "CLI gates run gofmt -l (same as CI go job)" "run_cli_gates has no gofmt check"
fi

printf '\n-- empty-range / origin-missing contracts --\n'

if grep -q 'allow-empty-range' "$RELEASE_SH" \
  && grep -q 'empty range' "$RELEASE_SH" \
  && grep -q 'ALLOW_EMPTY_RANGE' "$RELEASE_SH"; then
  pass "empty-range refuse contract present in release.sh"
else
  fail_case "empty-range refuse contract present in release.sh" "missing allow-empty-range / empty range logic"
fi

if grep -n 'not found after fetch' "$RELEASE_SH" | grep -q 'origin/'; then
  if grep -B3 -A3 'not found after fetch' "$RELEASE_SH" | grep -q 'DRY_RUN'; then
    pass "missing-origin hard-fail (non-dry-run) contract present"
  else
    fail_case "missing-origin hard-fail (non-dry-run) contract present" "found message but no DRY_RUN branch nearby"
  fi
else
  fail_case "missing-origin hard-fail (non-dry-run) contract present" "missing origin-not-found error string"
fi

if grep -n 'latest_tag' "$RELEASE_SH" | head -1 >/dev/null \
  && grep -A20 '^latest_tag()' "$RELEASE_SH" | grep -q '\[0-9\]'; then
  pass "strict tag regex used in latest_tag path"
else
  fail_case "strict tag regex used in latest_tag path" "could not find strict filter in latest_tag"
fi

probe_empty_range() {
  local commit_count="$1" allow="$2"
  if [[ "${commit_count}" -eq 0 && "$allow" -eq 0 ]]; then
    return 1
  fi
  return 0
}
if ! probe_empty_range 0 0; then
  pass "empty-range pure: refuse when count=0 and no override"
else
  fail_case "empty-range pure: refuse when count=0 and no override" "should refuse"
fi
if probe_empty_range 0 1; then
  pass "empty-range pure: allow when --allow-empty-range"
else
  fail_case "empty-range pure: allow when --allow-empty-range" "should allow"
fi
if probe_empty_range 3 0; then
  pass "empty-range pure: allow when commits exist"
else
  fail_case "empty-range pure: allow when commits exist" "should allow"
fi

printf '\n-- temp git fixture (strict local tags) --\n'
_tmp="$(mktemp -d "${TMPDIR:-/tmp}/test-release.XXXXXX")"
cleanup_tmp() { rm -rf "$_tmp"; }
trap cleanup_tmp EXIT

(
  cd "$_tmp"
  git init -q -b main
  git config user.email "test@example.com"
  git config user.name "test-release"
  echo ok > README
  git add README
  git commit -q -m "init"
  git tag v1.0.0
  git tag v1.2.3-rc1
  git tag v1.1.0
  git tag v1.2.3.4
  git tag not-semver
)

_local_latest="$(
  cd "$_tmp"
  git tag -l 'v[0-9]*.[0-9]*.[0-9]*' \
    | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' \
    | sort -V \
    | tail -1 || true
)"
assert_eq "temp-repo strict latest ignores rc/multi-dot" "v1.1.0" "$_local_latest"

printf '\n-- temp git fixture (commit range base = tag reachable from HEAD) --\n'
# A tag cut on a side branch (hotfix) is the global max but not in main's
# history: bump from it, but take the commit range from the nearest reachable tag.
# shellcheck disable=SC1090
eval "$(extract_fn reachable_tag)" 2>/dev/null || true
_tmp_rt="$(mktemp -d "${TMPDIR:-/tmp}/test-release-reachable.XXXXXX")"
cleanup_tmp_rt() { rm -rf "$_tmp_rt"; }
trap 'cleanup_tmp; cleanup_tmp_rt' EXIT
(
  cd "$_tmp_rt"
  git init -q -b main
  git config user.email "test@example.com"
  git config user.name "test-release"
  echo a > file.txt && git add file.txt && git commit -q -m "base"
  git tag v0.1.0
  git tag v0.1.1-rc1
  git checkout -q -b hotfix
  echo fix >> file.txt && git commit -q -am "hotfix"
  git tag v0.1.1
  git checkout -q main
  echo b >> file.txt && git commit -q -am "main work"
)
if declare -F reachable_tag >/dev/null; then
  assert_eq "reachable_tag skips side-branch tag v0.1.1" "v0.1.0" "$(cd "$_tmp_rt" && reachable_tag)"
  assert_eq "reachable_tag on hotfix branch sees v0.1.1" "v0.1.1" "$(cd "$_tmp_rt" && git checkout -q hotfix && reachable_tag)"
else
  fail_case "reachable_tag skips side-branch tag v0.1.1" "reachable_tag() missing from release.sh"
fi
if grep -q 'RANGE_BASE="\${RANGE_TAG:-}"' "$RELEASE_SH"; then
  pass "commit range uses the reachable tag, not the global max"
else
  fail_case "commit range uses the reachable tag, not the global max" "RANGE_BASE not wired to RANGE_TAG"
fi

printf '\n-- temp git fixture (squash base = commits not yet on origin) --\n'
# --squash folds only the unpushed stack: base is origin/<branch>, so the squash
# commit fast-forwards origin and pushed (PR-merged) history is never rewritten.
# shellcheck disable=SC1090
eval "$(extract_fn squash_base)" 2>/dev/null || true
_tmp_sb="$(mktemp -d "${TMPDIR:-/tmp}/test-release-squashbase.XXXXXX")"
cleanup_tmp_sb() { rm -rf "$_tmp_sb"; }
trap 'cleanup_tmp; cleanup_tmp_rt; cleanup_tmp_sb' EXIT
(
  cd "$_tmp_sb"
  git init -q --bare origin.git
  git init -q -b main work
  cd work
  git config user.email "test@example.com"
  git config user.name "test-release"
  git remote add origin ../origin.git
  echo a > file.txt && git add file.txt && git commit -q -m "base"
  git tag v0.1.0
  echo b >> file.txt && git commit -q -am "merged PR one"
  echo c >> file.txt && git commit -q -am "merged PR two"
  git push -q origin main
)
if declare -F squash_base >/dev/null; then
  set +e
  _sb_out="$(cd "$_tmp_sb/work" && squash_base main 2>&1)"
  _sb_rc=$?
  set -e
  if [[ "$_sb_rc" -ne 0 ]] && grep -q 'never rewrites' <<<"$_sb_out"; then
    pass "squash_base refuses when HEAD is already on origin (pushed history)"
  else
    fail_case "squash_base refuses when HEAD is already on origin (pushed history)" "rc=$_sb_rc out='$_sb_out'"
  fi

  (
    cd "$_tmp_sb/work"
    echo d >> file.txt && git commit -q -am "docs: promote CHANGELOGs"
    echo e >> file.txt && git commit -q -am "wip"
  )
  assert_eq "squash_base is origin/<branch> even when a tag is reachable" \
    "origin/main" "$(cd "$_tmp_sb/work" && squash_base main)"

  _sb_tree_before="$(cd "$_tmp_sb/work" && git rev-parse 'HEAD^{tree}')"
  _sb_origin_before="$(cd "$_tmp_sb/work" && git rev-parse origin/main)"
  (
    cd "$_tmp_sb/work"
    git reset -q --soft "$(squash_base main)"
    git commit -q -m "Release v0.2.0"
    git push -q origin refs/heads/main
  ) >/dev/null 2>&1
  assert_eq "squash folds the unpushed stack into one commit" \
    "1" "$(cd "$_tmp_sb/work" && git rev-list --count "$_sb_origin_before..HEAD")"
  assert_eq "squash commit carries the release message" \
    "Release v0.2.0" "$(cd "$_tmp_sb/work" && git log -1 --pretty=%s)"
  assert_eq "squash preserves the tree" "$_sb_tree_before" "$(cd "$_tmp_sb/work" && git rev-parse 'HEAD^{tree}')"
  assert_eq "squash of unpushed stack fast-forwards origin without force" \
    "$(cd "$_tmp_sb/work" && git rev-parse HEAD)" "$(git -C "$_tmp_sb/origin.git" rev-parse main)"
  assert_eq "squash leaves pushed commits in origin history" \
    "3" "$(git -C "$_tmp_sb/work" rev-list --count v0.1.0..origin/main)"

  set +e
  _sb_out="$(cd "$_tmp_sb/work" && git checkout -q -b master && squash_base master 2>&1)"
  _sb_rc=$?
  set -e
  if [[ "$_sb_rc" -ne 0 ]] && grep -q 'origin/master' <<<"$_sb_out"; then
    pass "squash_base refuses when origin/<branch> does not exist"
  else
    fail_case "squash_base refuses when origin/<branch> does not exist" "rc=$_sb_rc out='$_sb_out'"
  fi
else
  fail_case "squash_base refuses when HEAD is already on origin (pushed history)" "squash_base() missing from release.sh"
fi
if grep -q 'SQUASH_BASE="\$(squash_base "\$BRANCH")"' "$RELEASE_SH"; then
  pass "release.sh takes the squash base from squash_base"
else
  fail_case "release.sh takes the squash base from squash_base" "SQUASH_BASE not wired to squash_base"
fi

printf '\n-- CHANGELOG readiness (one [Unreleased] + section per tag) --\n'
# shellcheck disable=SC1090
eval "$(extract_fn changelog_problems)"
_tmp_cl="$(mktemp -d "${TMPDIR:-/tmp}/test-release-changelog.XXXXXX")"
cleanup_tmp_cl() { rm -rf "$_tmp_cl"; }
trap 'cleanup_tmp; cleanup_tmp_rt; cleanup_tmp_sb; cleanup_tmp_cl' EXIT
mkdir -p "$_tmp_cl/packages/a" "$_tmp_cl/packages/b"
printf '## [Unreleased]\n\n## [0.6.0] - 2026-10-01\n\n- x\n' > "$_tmp_cl/packages/a/CHANGELOG.md"
printf '## [Unreleased]\n\n## [0.6.0] - 2026-10-01\n\nNo changes.\n' > "$_tmp_cl/packages/b/CHANGELOG.md"
assert_eq "changelog ready: every package has one [Unreleased] + [0.6.0]" "" "$(changelog_problems "$_tmp_cl" 0.6.0)"
assert_eq "changelog refuse: missing tag section" \
  "packages/a/CHANGELOG.md: no ## [0.6.1] section|packages/b/CHANGELOG.md: no ## [0.6.1] section" \
  "$(changelog_problems "$_tmp_cl" 0.6.1 | paste -sd'|' -)"
printf '## [Unreleased]\n\n## [0.6.0] - 2026-10-01\n\n## [Unreleased]\n' > "$_tmp_cl/packages/b/CHANGELOG.md"
assert_eq "changelog refuse: duplicate [Unreleased]" \
  "packages/b/CHANGELOG.md: 2 [Unreleased] sections (expected 1)" \
  "$(changelog_problems "$_tmp_cl" 0.6.0)"
assert_eq "changelog version dots are literal" \
  "packages/a/CHANGELOG.md: no ## [0x6x0] section|packages/b/CHANGELOG.md: 2 [Unreleased] sections (expected 1)|packages/b/CHANGELOG.md: no ## [0x6x0] section" \
  "$(changelog_problems "$_tmp_cl" 0x6x0 | paste -sd'|' -)"

if grep -q 'changelog_problems "\$ROOT"' "$RELEASE_SH"; then
  pass "release.sh checks CHANGELOG readiness for the new tag"
else
  fail_case "release.sh checks CHANGELOG readiness for the new tag" "changelog_problems not called on ROOT"
fi

printf '\n-- Rust crate version (Cargo.toml + Cargo.lock follow the tag) --\n'
# shellcheck disable=SC1090
eval "$(extract_fn crate_version_problems)" 2>/dev/null || true
_tmp_cv="$(mktemp -d "${TMPDIR:-/tmp}/test-release-crate-version.XXXXXX")"
cleanup_tmp_cv() { rm -rf "$_tmp_cv"; }
trap 'cleanup_tmp; cleanup_tmp_rt; cleanup_tmp_sb; cleanup_tmp_cl; cleanup_tmp_cv' EXIT
_cv_crate="$_tmp_cv/packages/laravel-capabilities-rust"
mkdir -p "$_cv_crate"
# $1 = [package] version, $2 = the crate's own Cargo.lock entry version; "-" leaves that
# line (or lock entry) out. A table above [package] and lock entries above the crate's
# own carry the tag version too, and the parsers stop at their first hit, so only the
# right lines count.
write_crate_fixture() {
  local toml_ver="" lock_entry=""
  [[ "$1" == "-" ]] || toml_ver="$(printf 'version = "%s"\n' "$1")"
  [[ "$2" == "-" ]] || lock_entry="$(printf '[[package]]\nname = "laravel-capabilities"\nversion = "%s"\ndependencies = [\n "serde",\n]\n' "$2")"
  printf '[workspace.package]\nversion = "0.6.0"\n\n[package]\nname = "laravel-capabilities"\n%s\nedition = "2024"\n\n[dependencies.serde]\nversion = "0.6.0"\n' \
    "$toml_ver" > "$_cv_crate/Cargo.toml"
  printf 'version = 4\n\n[[package]]\nname = "laravel"\nversion = "0.6.0"\n\n[[package]]\nname = "laravel-capabilities-x"\nversion = "0.6.0"\n\n%s\n\n[[package]]\nname = "serde"\nversion = "0.6.0"\n' \
    "$lock_entry" > "$_cv_crate/Cargo.lock"
}
if declare -F crate_version_problems >/dev/null; then
  write_crate_fixture 0.6.0 0.6.0
  assert_eq "crate version ready: Cargo.toml and Cargo.lock both say 0.6.0" "" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0)"
  write_crate_fixture 0.1.0 0.6.0
  assert_eq "crate version refuse: Cargo.toml [package] version differs from the tag" \
    "packages/laravel-capabilities-rust/Cargo.toml: [package] version is 0.1.0 (expected 0.6.0)" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0)"
  write_crate_fixture 0.6.0 0.1.0
  assert_eq "crate version refuse: Cargo.lock laravel-capabilities entry differs from the tag" \
    "packages/laravel-capabilities-rust/Cargo.lock: laravel-capabilities version is 0.1.0 (expected 0.6.0)" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0)"
  write_crate_fixture 0.1.0 0.1.0
  assert_eq "crate version refuse: both files differ, one line each" \
    "packages/laravel-capabilities-rust/Cargo.toml: [package] version is 0.1.0 (expected 0.6.0)|packages/laravel-capabilities-rust/Cargo.lock: laravel-capabilities version is 0.1.0 (expected 0.6.0)" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0 | paste -sd'|' -)"
  write_crate_fixture 0x6x0 0x6x0
  assert_eq "crate version dots are literal" \
    "packages/laravel-capabilities-rust/Cargo.toml: [package] version is 0x6x0 (expected 0.6.0)|packages/laravel-capabilities-rust/Cargo.lock: laravel-capabilities version is 0x6x0 (expected 0.6.0)" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0 | paste -sd'|' -)"
  write_crate_fixture - -
  assert_eq "crate version refuse: no [package] version and no laravel-capabilities lock entry, decoys at the tag version" \
    "packages/laravel-capabilities-rust/Cargo.toml: no [package] version (expected 0.6.0)|packages/laravel-capabilities-rust/Cargo.lock: no laravel-capabilities entry (expected 0.6.0)" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0 | paste -sd'|' -)"
  rm -f "$_cv_crate/Cargo.toml" "$_cv_crate/Cargo.lock"
  assert_eq "crate version refuse: missing Cargo.toml and Cargo.lock" \
    "packages/laravel-capabilities-rust/Cargo.toml: no [package] version (expected 0.6.0)|packages/laravel-capabilities-rust/Cargo.lock: no laravel-capabilities entry (expected 0.6.0)" \
    "$(crate_version_problems "$_tmp_cv" 0.6.0 | paste -sd'|' -)"
else
  fail_case "crate_version_problems prints one line per Rust crate version mismatch" "crate_version_problems() missing from release.sh"
fi

if grep -q 'crate_version_problems "\$ROOT"' "$RELEASE_SH"; then
  pass "release.sh checks the Rust crate version for the new tag"
else
  fail_case "release.sh checks the Rust crate version for the new tag" "crate_version_problems not called on ROOT"
fi
# A real release refuses (fail) and a dry run only warns, as for CHANGELOGs; the
# check runs before the confirm prompt and the --squash reset/push.
_cv_block="$(awk '/^CRATE_VERSION_PROBLEMS=/ { on = 1 } on { print } on && /^fi$/ { exit }' "$RELEASE_SH")"
if grep -q 'if \[\[ "\$DRY_RUN" -eq 0 \]\]; then' <<<"$_cv_block" \
  && grep -q '^    fail .*packages/laravel-capabilities-rust/Cargo.toml.*packages/laravel-capabilities-rust/Cargo.lock' <<<"$_cv_block" \
  && grep -q '^  log "warning: ' <<<"$_cv_block"; then
  pass "crate version mismatch fails a real release (naming both files) and only warns on --dry-run"
else
  fail_case "crate version mismatch fails a real release (naming both files) and only warns on --dry-run" "block: $(head -1 <<<"$_cv_block")"
fi
_ln_cv="$(grep -n -m1 '^CRATE_VERSION_PROBLEMS=' "$RELEASE_SH" | cut -d: -f1 || true)"
_ln_cv_confirm="$(grep -n -m1 '^  read -r -p "Proceed with gates' "$RELEASE_SH" | cut -d: -f1 || true)"
_ln_cv_squash="$(grep -n -m1 '^  SQUASH_BASE="\$(squash_base' "$RELEASE_SH" | cut -d: -f1 || true)"
if [[ -n "$_ln_cv" && -n "$_ln_cv_confirm" && -n "$_ln_cv_squash" ]] \
  && (( _ln_cv < _ln_cv_squash && _ln_cv < _ln_cv_confirm )); then
  pass "crate version check runs before the confirm and the --squash push"
else
  fail_case "crate version check runs before the confirm and the --squash push" \
    "lines: check=$_ln_cv confirm=$_ln_cv_confirm squash_base=$_ln_cv_squash"
fi

# release.sh itself, in a throwaway repo whose crate is still at 0.1.0 and whose
# CHANGELOG is ready for v0.1.1: a real `patch` release refuses at the crate check
# (were it to get past it, the Rust preflight or the confirm on empty stdin would stop
# it with a different error), and --dry-run warns and carries on. Gates are skipped; nothing is tagged or pushed.
_cv_e2e="$_tmp_cv/e2e"
(
  mkdir -p "$_cv_e2e" && cd "$_cv_e2e"
  git init -q --bare origin.git
  git init -q -b main work
  cd work
  git config user.email "test@example.com"
  git config user.name "test-release"
  git remote add origin ../origin.git
  mkdir -p scripts packages/a packages/laravel-capabilities-rust
  cp "$RELEASE_SH" scripts/release.sh
  printf '# Changelog\n\n## [Unreleased]\n\n## [0.1.1] - 2026-01-01\n\nNo changes.\n' > packages/a/CHANGELOG.md
  printf '[package]\nname = "laravel-capabilities"\nversion = "0.1.0"\n' > packages/laravel-capabilities-rust/Cargo.toml
  printf 'version = 4\n\n[[package]]\nname = "laravel-capabilities"\nversion = "0.1.0"\n' > packages/laravel-capabilities-rust/Cargo.lock
  git add -A && git commit -q -m "base"
  git tag v0.1.0
  echo b > packages/a/note.txt && git add -A && git commit -q -m "merged PR"
  git push -q origin main --tags
) >/dev/null 2>&1
set +e
_cv_real_err="$(cd "$_cv_e2e/work" && bash scripts/release.sh patch </dev/null 2>&1 >/dev/null)"
_cv_real_rc=$?
_cv_dry_out="$(cd "$_cv_e2e/work" && bash scripts/release.sh --dry-run --skip-php --skip-cli --skip-rust patch </dev/null 2>&1)"
_cv_dry_rc=$?
set -e
_cv_want_fail='error: Rust crate version not ready for v0.1.1 — set version = "0.1.1" in packages/laravel-capabilities-rust/Cargo.toml and the laravel-capabilities entry in packages/laravel-capabilities-rust/Cargo.lock to 0.1.1'
if [[ "$_cv_real_rc" -ne 0 ]] \
  && grep -qF '  packages/laravel-capabilities-rust/Cargo.toml: [package] version is 0.1.0 (expected 0.1.1)' <<<"$_cv_real_err" \
  && grep -qF '  packages/laravel-capabilities-rust/Cargo.lock: laravel-capabilities version is 0.1.0 (expected 0.1.1)' <<<"$_cv_real_err" \
  && [[ "$(grep '^error: ' <<<"$_cv_real_err")" == "$_cv_want_fail"* ]]; then
  pass "release.sh run: a real release with the crate at 0.1.0 refuses v0.1.1 at the crate check"
else
  fail_case "release.sh run: a real release with the crate at 0.1.0 refuses v0.1.1 at the crate check" \
    "rc=$_cv_real_rc stderr: $(tr '\n' '|' <<<"$_cv_real_err")"
fi
if [[ "$_cv_dry_rc" -eq 0 ]] \
  && grep -qF '==> warning: Rust crate version not ready for v0.1.1 (a real release would refuse)' <<<"$_cv_dry_out" \
  && ! grep -q '^error: ' <<<"$_cv_dry_out"; then
  pass "release.sh run: --dry-run with the crate at 0.1.0 only warns"
else
  fail_case "release.sh run: --dry-run with the crate at 0.1.0 only warns" \
    "rc=$_cv_dry_rc out: $(tr '\n' '|' <<<"$_cv_dry_out" | tail -c 600)"
fi

printf '\n-- Rust gates match the CI Rust job (.github/workflows/tests.yml) --\n'
WORKFLOW="$ROOT/.github/workflows/tests.yml"
_ci_rust_job="$(awk '
  /^  rust:/ { in_job = 1; next }
  in_job && /^  [A-Za-z0-9_-]+:/ { exit }
  in_job { print }
' "$WORKFLOW")"
_ci_rust_runs="$(sed -n 's/^ *run: \(..*\)$/\1/p' <<<"$_ci_rust_job")"
_ci_allowlist="$(sed -n "s/^ *COVERAGE_ALLOWLIST: '\(.*\)'\$/\1/p" <<<"$_ci_rust_job")"
_ci_toolchain="$(sed -n 's/^ *toolchain: *\(..*\)$/\1/p' <<<"$_ci_rust_job" | tr -d "\"'")"
_rel_rust_fn="$(extract_fn run_rust_gates)"
_rel_rust_runs="$(sed -n 's/^ *\(cargo .*\)$/\1/p' <<<"$_rel_rust_fn")"

if [[ -n "$_ci_rust_runs" ]] && grep -q 'working-directory: packages/laravel-capabilities-rust' <<<"$_ci_rust_job"; then
  pass "CI Rust job found (runs in packages/laravel-capabilities-rust)"
else
  fail_case "CI Rust job found (runs in packages/laravel-capabilities-rust)" "no rust job run steps in $WORKFLOW"
fi
assert_eq "run_rust_gates runs the CI Rust job's cargo commands, in order" "$_ci_rust_runs" "$_rel_rust_runs"
if [[ -n "$_ci_allowlist" ]] && grep -qF "COVERAGE_ALLOWLIST='$_ci_allowlist'" <<<"$_rel_rust_fn"; then
  pass "run_rust_gates uses the CI coverage allowlist ($_ci_allowlist)"
else
  fail_case "run_rust_gates uses the CI coverage allowlist" "CI='$_ci_allowlist' not set in run_rust_gates"
fi
if grep -A2 '^if \[\[ "\$SKIP_RUST" -eq 0 \]\]; then' "$RELEASE_SH" | grep -q '^  run_rust_gates$'; then
  pass "release.sh runs run_rust_gates unless --skip-rust"
else
  fail_case "release.sh runs run_rust_gates unless --skip-rust" "run_rust_gates not wired to SKIP_RUST"
fi
if sed -n '/^MESSAGE="Release/,/^Commit:/p' "$RELEASE_SH" | grep -q '  - rust: cargo'; then
  pass "tag message lists the Rust gates"
else
  fail_case "tag message lists the Rust gates" "annotated tag message has no rust gate line"
fi
# Line of the first match of an ERE in release.sh (0 when absent).
release_line() { grep -n -m1 -E "$1" "$RELEASE_SH" | cut -d: -f1 || true; }
_ln_rust="$(release_line '^  run_rust_gates$')"
_ln_passed="$(release_line '^log "All quality gates passed"')"
_ln_dry="$(release_line '^if \[\[ "\$DRY_RUN" -eq 1 \]\]; then')"
_ln_tag="$(release_line '^git tag -a ')"
if [[ -n "$_ln_rust" && -n "$_ln_passed" && -n "$_ln_dry" && -n "$_ln_tag" ]] \
  && (( _ln_rust < _ln_passed && _ln_passed < _ln_dry && _ln_dry < _ln_tag )); then
  pass "Rust gates run before 'All quality gates passed', the dry-run exit and the tag"
else
  fail_case "Rust gates run before 'All quality gates passed', the dry-run exit and the tag" \
    "lines: run_rust_gates=$_ln_rust passed=$_ln_passed dry-run=$_ln_dry tag=$_ln_tag"
fi
_ln_pre="$(release_line '^  rust_preflight$')"
_ln_confirm="$(release_line '^  read -r -p "Proceed with gates')"
_ln_squash="$(release_line '^    git reset --soft "\$SQUASH_BASE"')"
if [[ -n "$_ln_pre" && -n "$_ln_confirm" && -n "$_ln_squash" ]] \
  && (( _ln_pre < _ln_confirm && _ln_confirm < _ln_squash )) \
  && grep -q '^if \[\[ "\$SKIP_RUST" -eq 0 \]\]; then' <<<"$(grep -B1 '^  rust_preflight$' "$RELEASE_SH")"; then
  pass "Rust preflight runs unless --skip-rust, before the confirm and the --squash push"
else
  fail_case "Rust preflight runs unless --skip-rust, before the confirm and the --squash push" \
    "lines: rust_preflight=$_ln_pre confirm=$_ln_confirm squash=$_ln_squash"
fi
if [[ -n "$_ci_toolchain" ]]; then
  pass "CI Rust job pins a toolchain ($_ci_toolchain)"
else
  fail_case "CI Rust job pins a toolchain" "no toolchain: in the rust job of $WORKFLOW"
fi

printf '\n-- Rust gates (run_rust_gates with a fake cargo) --\n'
# shellcheck disable=SC1090
eval "$_rel_rust_fn" 2>/dev/null || true
eval "$(extract_fn rust_preflight)" 2>/dev/null || true
_tmp_rs="$(mktemp -d "${TMPDIR:-/tmp}/test-release-rust.XXXXXX")"
cleanup_tmp_rs() { rm -rf "$_tmp_rs"; }
trap 'cleanup_tmp; cleanup_tmp_rt; cleanup_tmp_sb; cleanup_tmp_cl; cleanup_tmp_cv; cleanup_tmp_rs' EXIT
mkdir -p "$_tmp_rs/root/packages/laravel-capabilities-rust" "$_tmp_rs/root/.github/workflows" \
  "$_tmp_rs/nopin/packages/laravel-capabilities-rust" "$_tmp_rs/bin" "$_tmp_rs/nocargo" "$_tmp_rs/nocrate" \
  "$_tmp_rs/norustc"
cp "$WORKFLOW" "$_tmp_rs/root/.github/workflows/tests.yml"
cat >"$_tmp_rs/bin/rustc" <<'EOF'
#!/usr/bin/env bash
printf '%s|%s\n' "${PWD##*/}" "$*" >>"$FAKE_RUSTC_LOG"
[[ "$*" == "--version" ]] || exit 2
printf 'rustc %s (0000000 2026-01-01)\n' "$FAKE_RUSTC_VERSION"
EOF
chmod +x "$_tmp_rs/bin/rustc"
cat >"$_tmp_rs/bin/cargo" <<'EOF'
#!/usr/bin/env bash
printf '%s|%s\n' "${PWD##*/}" "$*" >>"$FAKE_CARGO_LOG"
if [[ -n "${FAKE_CARGO_FAIL:-}" && "$*" == "$FAKE_CARGO_FAIL" ]]; then
  exit 101
fi
exit 0
EOF
chmod +x "$_tmp_rs/bin/cargo"
# Fake cargo, the real awk and no rustc at all.
ln -s "$_tmp_rs/bin/cargo" "$_tmp_rs/norustc/cargo"
ln -s "$(command -v awk)" "$_tmp_rs/norustc/awk"

# Runs rust_preflight then run_rust_gates in a subshell with errexit on and release.sh's exiting fail(),
# as release.sh runs it. Args: root, PATH, cargo call log, cargo args to fail on,
# rustc version the fake reports (default: the version the CI Rust job pins).
# The fake rustc logs its calls to "<cargo call log>.rustc".
run_fake_rust_gates() {
  (
    set -e
    fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
    log() { :; }
    ROOT="$1"
    eval "$(grep -m1 '^CRATE_DIR=' "$RELEASE_SH")"
    PATH="$2"
    export FAKE_CARGO_LOG="$3" FAKE_CARGO_FAIL="${4:-}" FAKE_RUSTC_VERSION="${5:-$_ci_toolchain}" \
      FAKE_RUSTC_LOG="$3.rustc"
    : >"$FAKE_CARGO_LOG"
    : >"$FAKE_RUSTC_LOG"
    rust_preflight
    run_rust_gates
  )
}

if declare -F run_rust_gates >/dev/null && declare -F rust_preflight >/dev/null; then
  _rs_crate="laravel-capabilities-rust"
  set +e
  run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/bin:$PATH" "$_tmp_rs/ok.log" >/dev/null 2>&1
  _rs_rc=$?
  set -e
  assert_eq "run_rust_gates passes when every cargo gate passes" "0" "$_rs_rc"
  assert_eq "run_rust_gates runs every cargo gate in the crate, in CI order" \
    "$_rs_crate|llvm-cov --version
$_rs_crate|fmt --check
$_rs_crate|clippy --all-targets -- -D warnings
$_rs_crate|clippy --all-targets --features mysql,postgres,sqlite -- -D warnings
$_rs_crate|test
$_rs_crate|test --features mysql,postgres,sqlite
$_rs_crate|llvm-cov --features mysql,postgres,sqlite --ignore-filename-regex src/laravel_db\.rs --fail-under-lines 95" \
    "$(cat "$_tmp_rs/ok.log")"
  assert_eq "the Rust preflight asks rustc for its version in the crate, where a rustup override applies" \
    "$_rs_crate|--version" "$(cat "$_tmp_rs/ok.log.rustc")"

  set +e
  run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/bin:$PATH" "$_tmp_rs/clippy.log" \
    "clippy --all-targets -- -D warnings" >/dev/null 2>&1
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && ! grep -q '|test' "$_tmp_rs/clippy.log" && ! grep -q 'fail-under-lines' "$_tmp_rs/clippy.log"; then
    pass "run_rust_gates stops at the first failing cargo gate"
  else
    fail_case "run_rust_gates stops at the first failing cargo gate" "rc=$_rs_rc log='$(cat "$_tmp_rs/clippy.log")'"
  fi

  set +e
  run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/bin:$PATH" "$_tmp_rs/cov.log" \
    "llvm-cov --features mysql,postgres,sqlite --ignore-filename-regex src/laravel_db\.rs --fail-under-lines 95" >/dev/null 2>&1
  _rs_rc=$?
  set -e
  assert_eq "run_rust_gates fails when the coverage floor fails" "1" "$((_rs_rc != 0))"

  set +e
  _rs_err="$(run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/bin:$PATH" "$_tmp_rs/nollvm.log" "llvm-cov --version" 2>&1 >/dev/null)"
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && grep -q 'cargo-llvm-cov' <<<"$_rs_err" && ! grep -q 'fmt --check' "$_tmp_rs/nollvm.log"; then
    pass "the Rust preflight refuses before any gate when cargo llvm-cov is missing"
  else
    fail_case "the Rust preflight refuses before any gate when cargo llvm-cov is missing" "rc=$_rs_rc err='$_rs_err'"
  fi

  set +e
  _rs_err="$(run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/nocargo" "$_tmp_rs/nocargo.log" 2>&1 >/dev/null)"
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && grep -q 'cargo not found on PATH' <<<"$_rs_err"; then
    pass "the Rust preflight refuses when cargo is not on PATH"
  else
    fail_case "the Rust preflight refuses when cargo is not on PATH" "rc=$_rs_rc err='$_rs_err'"
  fi

  set +e
  _rs_err="$(run_fake_rust_gates "$_tmp_rs/nocrate" "$_tmp_rs/bin:$PATH" "$_tmp_rs/nocrate.log" 2>&1 >/dev/null)"
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && grep -q 'packages/laravel-capabilities-rust missing' <<<"$_rs_err" \
    && [[ ! -s "$_tmp_rs/nocrate.log" ]]; then
    pass "the Rust preflight refuses when the crate is missing"
  else
    fail_case "the Rust preflight refuses when the crate is missing" "rc=$_rs_rc err='$_rs_err'"
  fi

  set +e
  _rs_err="$(run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/bin:$PATH" "$_tmp_rs/rustc.log" "" "0.0.1" 2>&1 >/dev/null)"
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && grep -q "rustc 0.0.1 does not match the CI Rust job's toolchain $_ci_toolchain" <<<"$_rs_err" \
    && [[ ! -s "$_tmp_rs/rustc.log" ]]; then
    pass "the Rust preflight refuses before any cargo call when rustc is not the CI-pinned toolchain"
  else
    fail_case "the Rust preflight refuses before any cargo call when rustc is not the CI-pinned toolchain" "rc=$_rs_rc err='$_rs_err' log='$(cat "$_tmp_rs/rustc.log")'"
  fi

  set +e
  _rs_err="$(run_fake_rust_gates "$_tmp_rs/nopin" "$_tmp_rs/bin:$PATH" "$_tmp_rs/nopin.log" 2>&1 >/dev/null)"
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && grep -q 'no pinned toolchain in the CI Rust job' <<<"$_rs_err" \
    && [[ ! -s "$_tmp_rs/nopin.log" ]]; then
    pass "the Rust preflight refuses when the CI Rust job's toolchain cannot be read"
  else
    fail_case "the Rust preflight refuses when the CI Rust job's toolchain cannot be read" "rc=$_rs_rc err='$_rs_err'"
  fi

  set +e
  _rs_err="$(run_fake_rust_gates "$_tmp_rs/root" "$_tmp_rs/norustc" "$_tmp_rs/norustc.log" 2>&1 >/dev/null)"
  _rs_rc=$?
  set -e
  if [[ "$_rs_rc" -ne 0 ]] && grep -q "rustc (not found) does not match the CI Rust job's toolchain $_ci_toolchain" <<<"$_rs_err" \
    && [[ ! -s "$_tmp_rs/norustc.log" ]]; then
    pass "the Rust preflight refuses before any cargo call when rustc is not on PATH"
  else
    fail_case "the Rust preflight refuses before any cargo call when rustc is not on PATH" "rc=$_rs_rc err='$_rs_err' log='$(cat "$_tmp_rs/norustc.log")'"
  fi
else
  fail_case "run_rust_gates runs every cargo gate in the crate, in CI order" "run_rust_gates() or rust_preflight() missing from release.sh"
fi

# 7. Every package the split mirrors ships a LICENSE and a SECURITY.md that names its
#    own public repo, so each mirror is complete from its first push.
printf '\n==> split packages ship LICENSE and SECURITY.md\n'
_split_yml="$ROOT/.github/workflows/split-packages.yml"
_split_pairs="$(awk '
  /^[[:space:]]*- path:[[:space:]]/ { path = $3; next }
  /^[[:space:]]*repo:[[:space:]]/ && path != "" { print path, $2; path = "" }
' "$_split_yml")"
if [[ "$(wc -l <<<"$_split_pairs")" -lt 5 ]]; then
  fail_case "split matrix lists every package" "pairs='$_split_pairs'"
fi
while read -r _sp_path _sp_repo; do
  [[ -n "$_sp_path" ]] || continue
  _sp_name="$_sp_path ships LICENSE (MIT) and SECURITY.md naming $_sp_repo"
  if [[ -f "$ROOT/$_sp_path/LICENSE" ]] && grep -q '^MIT License$' "$ROOT/$_sp_path/LICENSE" \
    && [[ -f "$ROOT/$_sp_path/SECURITY.md" ]] \
    && grep -qF "[$_sp_repo](https://github.com/$_sp_repo)" "$ROOT/$_sp_path/SECURITY.md"; then
    pass "$_sp_name"
  else
    fail_case "$_sp_name" "missing LICENSE, its MIT line, SECURITY.md or its link to $_sp_repo"
  fi
done <<<"$_split_pairs"

# 8. The split mirrors through scripts/mirror-package.sh, and CI's rust-mirror job builds
#    the crate from that same script, so the build check sees the file set the split ships.
printf '\n==> the split and the CI rust-mirror job share one mirror script\n'
if grep -q '^ *bash scripts/mirror-package.sh "\$PACKAGE_PATH" "\$work"$' "$_split_yml" \
  && ! grep -q 'rsync' "$_split_yml"; then
  pass "split-packages.yml mirrors with scripts/mirror-package.sh and no rsync of its own"
else
  fail_case "split-packages.yml mirrors with scripts/mirror-package.sh and no rsync of its own" "no mirror-package.sh call, or an inline rsync, in $_split_yml"
fi
_ci_mirror_job="$(awk '
  /^  rust-mirror:/ { in_job = 1; next }
  in_job && /^  [A-Za-z0-9_-]+:/ { exit }
  in_job { print }
' "$ROOT/.github/workflows/tests.yml")"
if grep -q '^ *run: bash scripts/check-rust-mirror.sh$' <<<"$_ci_mirror_job" \
  && grep -q 'mirror-package.sh' "$ROOT/scripts/check-rust-mirror.sh"; then
  pass "CI rust-mirror job builds the crate from scripts/mirror-package.sh's output"
else
  fail_case "CI rust-mirror job builds the crate from scripts/mirror-package.sh's output" "rust-mirror job or its mirror-package.sh call missing"
fi

# 9. crates.io: a real release needs a crates.io credential before the confirm and the
#    --squash push; `cargo publish --dry-run --locked` gates before the tag (skipped with
#    --skip-rust); `cargo publish --locked` runs only after the tag push and never on
#    --dry-run; a failing publish exits non-zero and leaves the pushed tag alone.
#    release.sh runs in throwaway repos against stub composer, go, gofmt, rustc and cargo
#    on PATH; the stub cargo records its arguments and never reaches the network.
printf '\n==> crates.io publish\n'
_tmp_cr="$(mktemp -d "${TMPDIR:-/tmp}/test-release-crates.XXXXXX")"
cleanup_tmp_cr() { rm -rf "$_tmp_cr"; }
trap 'cleanup_tmp; cleanup_tmp_rt; cleanup_tmp_sb; cleanup_tmp_cl; cleanup_tmp_cv; cleanup_tmp_rs; cleanup_tmp_cr' EXIT
mkdir -p "$_tmp_cr/bin" "$_tmp_cr/cargo-home-empty" "$_tmp_cr/cargo-home-login" \
  "$_tmp_cr/cargo-home-other" "$_tmp_cr/cargo-home-legacy" "$_tmp_cr/home/.cargo" \
  "$_tmp_cr/cargo-home-emptytok" "$_tmp_cr/cargo-home-squote"
printf '[registry]\ntoken = "not-a-real-token"\n' >"$_tmp_cr/cargo-home-login/credentials.toml"
# A token for another registry only, and an empty [registry] table: no crates.io token.
printf '[registry]\n\n[registries.internal]\ntoken = "not-a-real-token"\n' >"$_tmp_cr/cargo-home-other/credentials.toml"
# An empty crates.io token, and a single-quoted one.
printf '[registry]\ntoken = ""\n' >"$_tmp_cr/cargo-home-emptytok/credentials.toml"
printf "[registry]\ntoken = 'not-a-real-token'\n" >"$_tmp_cr/cargo-home-squote/credentials.toml"
# The legacy file name cargo still reads.
printf '[registry]\ntoken = "not-a-real-token"\n' >"$_tmp_cr/cargo-home-legacy/credentials"
# The default $HOME/.cargo, used when CARGO_HOME is unset.
printf '[registry]\ntoken = "not-a-real-token"\n' >"$_tmp_cr/home/.cargo/credentials.toml"
for _cr_tool in composer go gofmt; do
  printf '#!/usr/bin/env bash\nexit 0\n' >"$_tmp_cr/bin/$_cr_tool"
  chmod +x "$_tmp_cr/bin/$_cr_tool"
done
cat >"$_tmp_cr/bin/rustc" <<'EOF'
#!/usr/bin/env bash
printf 'rustc %s (0000000 2026-01-01)\n' "$FAKE_RUSTC_VERSION"
EOF
chmod +x "$_tmp_cr/bin/rustc"
# One line per call: args|whether v0.1.1 is a local tag|whether origin has it|the
# directory cargo runs in.
cat >"$_tmp_cr/bin/cargo" <<'EOF'
#!/usr/bin/env bash
local_tag="$(git tag -l v0.1.1)"
origin_tag="$(git ls-remote --tags origin refs/tags/v0.1.1 | wc -l | tr -d ' ')"
printf '%s|local=%s|origin=%s|dir=%s\n' "$*" "${local_tag:-none}" "$origin_tag" "$(basename "$PWD")" >>"$FAKE_CARGO_LOG"
if [[ -n "${FAKE_CARGO_FAIL:-}" && "$*" == "$FAKE_CARGO_FAIL" ]]; then
  exit 101
fi
exit 0
EOF
chmod +x "$_tmp_cr/bin/cargo"

# A repo ready for v0.1.1 (CHANGELOG, crate version, CI workflow for the rustc pin) and
# its bare origin, under $1. $2 = 1 adds one unpushed commit (for --squash).
make_publish_fixture() {
  local dir="$1" unpushed="${2:-0}"
  (
    mkdir -p "$dir" && cd "$dir"
    git init -q --bare origin.git
    git init -q -b main work
    cd work
    git config user.email "test@example.com"
    git config user.name "test-release"
    git remote add origin ../origin.git
    mkdir -p scripts packages/a packages/capabilities-cli packages/laravel-capabilities-rust \
      .github/workflows vendor/bin
    cp "$RELEASE_SH" scripts/release.sh
    cp "$WORKFLOW" .github/workflows/tests.yml
    printf 'vendor/\n' >.gitignore
    printf '#!/usr/bin/env bash\nexit 0\n' >vendor/bin/pest
    chmod +x vendor/bin/pest
    printf 'package main\n' >packages/capabilities-cli/main.go
    printf '# Changelog\n\n## [Unreleased]\n\n## [0.1.1] - 2026-01-01\n\nNo changes.\n' >packages/a/CHANGELOG.md
    printf '[package]\nname = "laravel-capabilities"\nversion = "0.1.1"\n' >packages/laravel-capabilities-rust/Cargo.toml
    printf 'version = 4\n\n[[package]]\nname = "laravel-capabilities"\nversion = "0.1.1"\n' >packages/laravel-capabilities-rust/Cargo.lock
    git add -A && git commit -q -m "base"
    git tag v0.1.0
    echo b >packages/a/note.txt && git add -A && git commit -q -m "merged PR"
    git push -q origin main --tags
    if [[ "$unpushed" -eq 1 ]]; then
      echo c >packages/a/note.txt && git add -A && git commit -q -m "promote CHANGELOG"
    fi
  ) >/dev/null 2>&1
}

# Runs the fixture's release.sh. Args: fixture dir, cargo log, CARGO_HOME ("-" = unset,
# with HOME=$_tmp_cr/home), CARGO_REGISTRY_TOKEN ("-" = unset; "" = set but empty), cargo
# args to fail on, release.sh args... Stdin is /dev/null. Sets _cr_rc, _cr_out (stdout)
# and _cr_err (stderr).
run_publish_release() {
  local dir="$1" log="$2" cargo_home="$3" token="$4" failargs="$5"
  shift 5
  : >"$log"
  set +e
  (
    cd "$dir/work"
    unset CARGO_REGISTRY_TOKEN CARGO_HOME
    if [[ "$token" != "-" ]]; then export CARGO_REGISTRY_TOKEN="$token"; fi
    if [[ "$cargo_home" == "-" ]]; then export HOME="$_tmp_cr/home"; else export CARGO_HOME="$cargo_home"; fi
    export PATH="$_tmp_cr/bin:$PATH" FAKE_CARGO_LOG="$log" \
      FAKE_CARGO_FAIL="$failargs" FAKE_RUSTC_VERSION="$_ci_toolchain"
    bash scripts/release.sh "$@" </dev/null >"$log.out" 2>"$log.err"
  )
  _cr_rc=$?
  set -e
  _cr_out="$(cat "$log.out")"
  _cr_err="$(cat "$log.err")"
}

# Origin's v0.1.1 tag object, or "none".
origin_tag() { git -C "$1/work" ls-remote --tags origin refs/tags/v0.1.1 | awk '{ print $1 }' | grep . || echo none; }

# (a) No credential (CARGO_REGISTRY_TOKEN unset and no credentials.toml): a real release
# refuses before the confirm and the --squash push.
make_publish_fixture "$_tmp_cr/nocred"
run_publish_release "$_tmp_cr/nocred" "$_tmp_cr/nocred.log" "$_tmp_cr/cargo-home-empty" "-" "" patch
if [[ "$_cr_rc" -ne 0 ]] && grep -q '^error: .*cargo login' <<<"$_cr_err" \
  && ! grep -q 'aborted' <<<"$_cr_err" && ! grep -q '^publish' "$_tmp_cr/nocred.log" \
  && [[ "$(origin_tag "$_tmp_cr/nocred")" == "none" ]]; then
  pass "release.sh run: no crates.io credential refuses a real release before the confirm, saying to run cargo login"
else
  fail_case "release.sh run: no crates.io credential refuses a real release before the confirm, saying to run cargo login" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600) cargo: $(tr '\n' ' ' <"$_tmp_cr/nocred.log")"
fi
make_publish_fixture "$_tmp_cr/nocred-squash" 1
_cr_origin_before="$(git -C "$_tmp_cr/nocred-squash/origin.git" rev-parse main)"
_cr_head_before="$(git -C "$_tmp_cr/nocred-squash/work" rev-parse HEAD)"
run_publish_release "$_tmp_cr/nocred-squash" "$_tmp_cr/nocred-squash.log" "$_tmp_cr/cargo-home-empty" "-" "" --yes --squash patch
if [[ "$_cr_rc" -ne 0 ]] && grep -q '^error: .*cargo login' <<<"$_cr_err" \
  && [[ "$(git -C "$_tmp_cr/nocred-squash/origin.git" rev-parse main)" == "$_cr_origin_before" ]] \
  && [[ "$(git -C "$_tmp_cr/nocred-squash/work" rev-parse HEAD)" == "$_cr_head_before" ]] \
  && ! grep -q 'fmt --check' "$_tmp_cr/nocred-squash.log"; then
  pass "release.sh run: no crates.io credential refuses --yes --squash before the squash, its push and any gate"
else
  fail_case "release.sh run: no crates.io credential refuses --yes --squash before the squash, its push and any gate" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600) cargo: $(tr '\n' ' ' <"$_tmp_cr/nocred-squash.log")"
fi
_ln_cred="$(release_line '^if \[\[ "\$DRY_RUN" -eq 0 \]\] && ! crates_io_credential_present; then$')"
if [[ -n "$_ln_cred" && -n "$_ln_confirm" && -n "$_ln_squash" ]] \
  && (( _ln_cred < _ln_confirm && _ln_confirm < _ln_squash )); then
  pass "the crates.io credential check comes before the confirm and the --squash push"
else
  fail_case "the crates.io credential check comes before the confirm and the --squash push" \
    "lines: credential=$_ln_cred confirm=$_ln_confirm squash=$_ln_squash"
fi

# Only the legacy $CARGO_HOME/credentials file (no credentials.toml) is no credential
# by the rule: refused. Its own fixture, so a wrong release cannot break the next case.
make_publish_fixture "$_tmp_cr/cred-legacy"
run_publish_release "$_tmp_cr/cred-legacy" "$_tmp_cr/cred-legacy.log" "$_tmp_cr/cargo-home-legacy" "-" "" --yes patch
if [[ "$_cr_rc" -ne 0 ]] && grep -q '^error: .*cargo login' <<<"$_cr_err" \
  && ! grep -qE '^(fmt|publish)' "$_tmp_cr/cred-legacy.log"; then
  pass "release.sh run: only a legacy credentials file (no credentials.toml) is refused like a missing credential"
else
  fail_case "release.sh run: only a legacy credentials file (no credentials.toml) is refused like a missing credential" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600)"
fi

# A configured credential passes the check, and each run gets as far as the publish dry
# run, failed here to stop before the tag. One that looks unusable warns without
# refusing: CARGO_REGISTRY_TOKEN set but empty, or a credentials.toml with no
# [registry] token (only another registry's, or token = ""). A single-quoted token, and
# a [registry] token in the default $HOME/.cargo/credentials.toml (CARGO_HOME unset),
# pass with no warning.
# Cases: name:CARGO_HOME:CARGO_REGISTRY_TOKEN ("-" = unset):expected warning ("" = none).
make_publish_fixture "$_tmp_cr/cred"
for _cr_case in \
  "empty-token:$_tmp_cr/cargo-home-empty::CARGO_REGISTRY_TOKEN is set but empty" \
  "other-registry:$_tmp_cr/cargo-home-other:-:credentials.toml has no [registry] token" \
  "empty-registry-token:$_tmp_cr/cargo-home-emptytok:-:credentials.toml has no [registry] token" \
  "single-quoted-token:$_tmp_cr/cargo-home-squote:-:" \
  "default-home:-:-:"; do
  IFS=: read -r _cr_name _cr_home _cr_token _cr_warn <<<"$_cr_case"
  _cr_title="release.sh run: credential case $_cr_name passes the check with $([[ -n "$_cr_warn" ]] && echo "the warning '$_cr_warn'" || echo "no warning")"
  run_publish_release "$_tmp_cr/cred" "$_tmp_cr/cred-$_cr_name.log" "$_cr_home" "$_cr_token" \
    "publish --dry-run --locked" --yes patch
  if [[ -n "$_cr_warn" ]]; then
    _cr_warned="$(grep -F "==> warning: " <<<"$_cr_out" | grep -cF "$_cr_warn" || true)"
  else
    _cr_warned="$(grep -cF '==> warning: ' <<<"$_cr_out" || true)"
    _cr_warned=$(( _cr_warned == 0 ? 1 : 0 ))
  fi
  if [[ "$_cr_rc" -ne 0 ]] && ! grep -q 'cargo login' <<<"$_cr_err" \
    && [[ "$_cr_warned" -eq 1 ]] \
    && grep -q '^publish --dry-run --locked|' "$_tmp_cr/cred-$_cr_name.log"; then
    pass "$_cr_title"
  else
    fail_case "$_cr_title" \
      "rc=$_cr_rc warned=$_cr_warned stdout: $(tr '\n' '|' <<<"$_cr_out" | tail -c 400) stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 400)"
  fi
done

# The interactive confirm names the crates.io publish it authorises (stdin is
# /dev/null, so the prompt reads nothing and the release stops there).
run_publish_release "$_tmp_cr/cred" "$_tmp_cr/cred-confirm.log" "$_tmp_cr/cargo-home-login" "-" "" patch
if [[ "$_cr_rc" -ne 0 ]] && ! grep -qE '^(fmt|publish)' "$_tmp_cr/cred-confirm.log" \
  && sed -n '/^About to run quality gates and release:/,$p' <<<"$_cr_out" \
    | grep -qF 'crates.io: cargo publish --locked laravel-capabilities 0.1.1 after the tag push'; then
  pass "release.sh run: the confirm block names the crates.io publish"
else
  fail_case "release.sh run: the confirm block names the crates.io publish" \
    "rc=$_cr_rc stdout: $(tr '\n' '|' <<<"$_cr_out" | tail -c 600)"
fi

# --dry-run skips the credential check; (b) its gates end with the publish dry run, and
# (c) it never publishes.
make_publish_fixture "$_tmp_cr/dry"
run_publish_release "$_tmp_cr/dry" "$_tmp_cr/dry.log" "$_tmp_cr/cargo-home-empty" "-" "" --dry-run --skip-php --skip-cli patch
_cr_last="$(tail -1 "$_tmp_cr/dry.log")"
if [[ "$_cr_rc" -eq 0 ]] && [[ "$_cr_last" == "publish --dry-run --locked|local=none|origin=0|dir=laravel-capabilities-rust" ]] \
  && grep -q '^llvm-cov --features' "$_tmp_cr/dry.log" \
  && [[ "$(grep -c '^publish' "$_tmp_cr/dry.log")" -eq 1 ]] \
  && [[ -z "$(git -C "$_tmp_cr/dry/work" tag -l v0.1.1)" ]]; then
  pass "release.sh run: --dry-run with no credential runs cargo publish --dry-run --locked in the crate dir after the Rust gates and never publishes"
else
  fail_case "release.sh run: --dry-run with no credential runs cargo publish --dry-run --locked in the crate dir after the Rust gates and never publishes" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600) cargo: $(tr '\n' ' ' <"$_tmp_cr/dry.log")"
fi

# (d) --skip-rust also skips the publish dry run.
run_publish_release "$_tmp_cr/dry" "$_tmp_cr/dry-skip.log" "$_tmp_cr/cargo-home-empty" "-" "" --dry-run --skip-php --skip-cli --skip-rust patch
if [[ "$_cr_rc" -eq 0 ]] && [[ ! -s "$_tmp_cr/dry-skip.log" ]]; then
  pass "release.sh run: --dry-run --skip-rust skips the publish dry run"
else
  fail_case "release.sh run: --dry-run --skip-rust skips the publish dry run" \
    "rc=$_cr_rc cargo: $(tr '\n' ' ' <"$_tmp_cr/dry-skip.log")"
fi

# (b) A failing publish dry run stops before the tag.
make_publish_fixture "$_tmp_cr/dryfail"
run_publish_release "$_tmp_cr/dryfail" "$_tmp_cr/dryfail.log" "$_tmp_cr/cargo-home-login" "-" "publish --dry-run --locked" --yes patch
if [[ "$_cr_rc" -ne 0 ]] && [[ -z "$(git -C "$_tmp_cr/dryfail/work" tag -l v0.1.1)" ]] \
  && [[ "$(origin_tag "$_tmp_cr/dryfail")" == "none" ]] \
  && [[ "$(grep -c '^publish' "$_tmp_cr/dryfail.log")" -eq 1 ]]; then
  pass "release.sh run: a failing cargo publish --dry-run --locked stops a real release before the tag"
else
  fail_case "release.sh run: a failing cargo publish --dry-run --locked stops a real release before the tag" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600) cargo: $(tr '\n' ' ' <"$_tmp_cr/dryfail.log")"
fi

# (b)+(c) A real release with credentials.toml: the dry run before the tag exists,
# cargo publish --locked only once origin has the tag, and last.
make_publish_fixture "$_tmp_cr/real"
run_publish_release "$_tmp_cr/real" "$_tmp_cr/real.log" "$_tmp_cr/cargo-home-login" "-" "" --yes patch
_cr_publishes="$(grep '^publish' "$_tmp_cr/real.log" || true)"
if [[ "$_cr_rc" -eq 0 ]] \
  && [[ "$_cr_publishes" == $'publish --dry-run --locked|local=none|origin=0|dir=laravel-capabilities-rust\npublish --locked|local=v0.1.1|origin=1|dir=laravel-capabilities-rust' ]] \
  && [[ "$(tail -1 "$_tmp_cr/real.log")" == "publish --locked|local=v0.1.1|origin=1|dir=laravel-capabilities-rust" ]] \
  && grep -qF 'crates.io: laravel-capabilities 0.1.1' <<<"$_cr_out" \
  && ! grep -qF '==> warning: ' <<<"$_cr_out" \
  && grep -qxF "    git -C $_tmp_cr/real/work checkout --detach v0.1.1 && (cd $_tmp_cr/real/work/packages/laravel-capabilities-rust && cargo publish --locked)" <<<"$_cr_out" \
  && grep -qxF "    git -C $_tmp_cr/real/work checkout main" <<<"$_cr_out"; then
  pass "release.sh run: a real release runs the publish dry run before the tag and cargo publish --locked in the crate dir after the tag push, printing the rerun command first"
else
  fail_case "release.sh run: a real release runs the publish dry run before the tag and cargo publish --locked in the crate dir after the tag push, printing the rerun command first" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600) cargo: $(tr '\n' ' ' <"$_tmp_cr/real.log")"
fi

# (c) A failing publish (credential from CARGO_REGISTRY_TOKEN) exits non-zero, says the
# tag is pushed, prints the rerun command and leaves the tag where it is.
make_publish_fixture "$_tmp_cr/pubfail"
run_publish_release "$_tmp_cr/pubfail" "$_tmp_cr/pubfail.log" "$_tmp_cr/cargo-home-empty" "not-a-real-token" "publish --locked" --yes patch
_cr_tag_local="$(git -C "$_tmp_cr/pubfail/work" rev-parse -q --verify refs/tags/v0.1.1 || echo none)"
_cr_tag_origin="$(origin_tag "$_tmp_cr/pubfail")"
if [[ "$_cr_rc" -ne 0 ]] && [[ "$_cr_tag_local" != "none" && "$_cr_tag_local" == "$_cr_tag_origin" ]] \
  && grep -q 'already pushed' <<<"$_cr_err" \
  && [[ "$(tail -1 "$_tmp_cr/pubfail.log")" == "publish --locked|local=v0.1.1|origin=1|dir=laravel-capabilities-rust" ]] \
  && [[ "$(tail -2 <<<"$_cr_err")" == "    git -C $_tmp_cr/pubfail/work checkout --detach v0.1.1 && (cd $_tmp_cr/pubfail/work/packages/laravel-capabilities-rust && cargo publish --locked)"$'\n'"    git -C $_tmp_cr/pubfail/work checkout main" ]] \
  && grep -qF 'next patch release' <<<"$_cr_err" && grep -qF 'already on crates.io' <<<"$_cr_err" \
  && grep -qF 'https://crates.io/crates/laravel-capabilities/0.1.1' <<<"$_cr_err" \
  && grep -qF '(cd / && cargo info laravel-capabilities@0.1.1)' <<<"$_cr_err" \
  && grep -qxF "    git -C $_tmp_cr/pubfail/work checkout --detach v0.1.1 && (cd $_tmp_cr/pubfail/work/packages/laravel-capabilities-rust && cargo publish --locked)" <<<"$_cr_out"; then
  pass "release.sh run: a failing cargo publish --locked exits non-zero, printed the rerun command before publishing, says how to check crates.io, ends with the rerun and return commands and leaves the pushed tag"
else
  fail_case "release.sh run: a failing cargo publish --locked exits non-zero, printed the rerun command before publishing, says how to check crates.io, ends with the rerun and return commands and leaves the pushed tag" \
    "rc=$_cr_rc local=$_cr_tag_local origin=$_cr_tag_origin stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600)"
fi

# The printed commands work as printed: the rerun publishes from the tag in the crate
# dir (run from elsewhere, the caller's directory is unchanged), and the return command
# puts the checkout back on its branch.
_cr_rerun="$(tail -2 <<<"$_cr_err" | head -1 | sed 's/^    //')"
_cr_return="$(tail -1 <<<"$_cr_err" | sed 's/^    //')"
: >"$_tmp_cr/pubfail-rerun.log"
_cr_rerun_pwd="$(cd "$_tmp_cr" && PATH="$_tmp_cr/bin:$PATH" FAKE_CARGO_LOG="$_tmp_cr/pubfail-rerun.log" FAKE_CARGO_FAIL="" \
  bash -c "$_cr_rerun >/dev/null 2>&1 && pwd" || true)"
_cr_rerun_head="$(git -C "$_tmp_cr/pubfail/work" rev-parse HEAD)"
bash -c "$_cr_return" >/dev/null 2>&1 || true
if [[ "$(cat "$_tmp_cr/pubfail-rerun.log")" == "publish --locked|local=v0.1.1|origin=1|dir=laravel-capabilities-rust" ]] \
  && [[ "$_cr_rerun_pwd" == "$_tmp_cr" ]] \
  && [[ "$_cr_rerun_head" == "$(git -C "$_tmp_cr/pubfail/work" rev-parse 'v0.1.1^{commit}')" ]] \
  && [[ "$(git -C "$_tmp_cr/pubfail/work" symbolic-ref -q --short HEAD)" == "main" ]]; then
  pass "release.sh run: the printed rerun command publishes the tagged tree and the return command restores the branch"
else
  fail_case "release.sh run: the printed rerun command publishes the tagged tree and the return command restores the branch" \
    "rerun=$_cr_rerun pwd=$_cr_rerun_pwd log: $(cat "$_tmp_cr/pubfail-rerun.log") head=$_cr_rerun_head"
fi

# A rejected tag push never reaches cargo publish --locked: no crates.io version without
# a tag on origin.
make_publish_fixture "$_tmp_cr/pushfail"
printf '#!/usr/bin/env bash\nwhile read -r _old _new ref; do\n  [[ "$ref" == refs/tags/* ]] && exit 1\ndone\nexit 0\n' \
  >"$_tmp_cr/pushfail/origin.git/hooks/pre-receive"
chmod +x "$_tmp_cr/pushfail/origin.git/hooks/pre-receive"
run_publish_release "$_tmp_cr/pushfail" "$_tmp_cr/pushfail.log" "$_tmp_cr/cargo-home-login" "-" "" --yes patch
if [[ "$_cr_rc" -ne 0 ]] && [[ "$(grep '^publish' "$_tmp_cr/pushfail.log" | cut -d'|' -f1)" == "publish --dry-run --locked" ]] \
  && [[ "$(origin_tag "$_tmp_cr/pushfail")" == "none" ]] \
  && [[ -z "$(git -C "$_tmp_cr/pushfail/work" tag -l v0.1.1)" ]]; then
  pass "release.sh run: a rejected tag push stops the release before cargo publish --locked"
else
  fail_case "release.sh run: a rejected tag push stops the release before cargo publish --locked" \
    "rc=$_cr_rc stderr: $(tr '\n' '|' <<<"$_cr_err" | tail -c 600) cargo: $(tr '\n' ' ' <"$_tmp_cr/pushfail.log")"
fi

# (e) --help's Quality gates block and the header comment list the gate and the publish step.
_cr_help="$(bash "$RELEASE_SH" --help | sed -n '/^Quality gates/,/^$/p')"
_cr_header="$(sed -n '1,/^set -euo pipefail$/p' "$RELEASE_SH")"
if grep -qF 'cargo publish --dry-run --locked' <<<"$_cr_help" && grep -qF 'cargo publish --locked' <<<"$_cr_help" \
  && grep -qF 'cargo publish --dry-run --locked' <<<"$_cr_header" && grep -qF 'cargo publish --locked' <<<"$_cr_header"; then
  pass "--help's Quality gates block and the header comment list cargo publish --dry-run --locked and cargo publish --locked"
else
  fail_case "--help's Quality gates block and the header comment list cargo publish --dry-run --locked and cargo publish --locked" "missing from --help's Quality gates block or the header"
fi

printf '\n==> summary: %s passed, %s failed\n' "$PASS" "$FAIL"
if [[ "$FAIL" -ne 0 ]]; then
  printf 'failed cases:\n' >&2
  for c in "${FAILED_CASES[@]}"; do
    printf '  - %s\n' "$c" >&2
  done
  exit 1
fi
printf 'all release ship-path self-tests passed\n'
exit 0
