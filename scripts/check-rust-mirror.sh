#!/usr/bin/env bash
# Build the Rust crate the way an app installs it from rawphp/laravel-capabilities-rust:
# mirror packages/laravel-capabilities-rust with scripts/mirror-package.sh (tests/
# stripped, outside the monorepo), commit it to a throwaway git repo, and `cargo build`
# a consumer crate that depends on it as a Cargo git dependency with the mysql feature
# (the install line in the crate README). The consumer resolves its own Cargo.lock.
#
# Usage: bash scripts/check-rust-mirror.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/rust-mirror.XXXXXX")"
trap 'rm -rf "$work"' EXIT

mkdir "$work/mirror"
bash "$root/scripts/mirror-package.sh" "$root/packages/laravel-capabilities-rust" "$work/mirror"
git -C "$work/mirror" init -q -b main
git -C "$work/mirror" add -A
git -C "$work/mirror" -c user.name=rust-mirror -c user.email=rust-mirror@example.invalid \
  commit -q -m "mirror"

mkdir -p "$work/consumer/src"
cat > "$work/consumer/Cargo.toml" <<EOF
[package]
name = "rust-mirror-consumer"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
laravel-capabilities = { git = "file://$work/mirror", branch = "main", features = ["mysql"] }
EOF
printf 'pub use laravel_capabilities;\n' > "$work/consumer/src/lib.rs"

(cd "$work/consumer" && cargo build)
echo "rust mirror: the mirrored crate builds as a git dependency (features = [\"mysql\"])"
