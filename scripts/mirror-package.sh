#!/usr/bin/env bash
# Copy one packages/<name> tree into DEST as its public package repo will hold it.
# The split workflow (.github/workflows/split-packages.yml) mirrors with this, and the
# CI rust-mirror job builds the Rust crate from this, so both see the same file set.
#
# Usage: bash scripts/mirror-package.sh <package path> <dest dir>
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <package path> <dest dir>" >&2
  exit 2
fi
src="$1"
dest="$2"
if [[ ! -d "$src" ]]; then
  echo "Missing package path: $src" >&2
  exit 1
fi

# dist/ is GoReleaser / local build output (untracked) and target/ is Cargo's; never
# mirror them. Package-root tests/ and phpunit.xml run only in the monorepo.
rsync -a --delete \
  --exclude '.git' \
  --exclude 'vendor/' \
  --exclude 'node_modules/' \
  --exclude 'dist/' \
  --exclude '/target/' \
  --exclude 'coverage/' \
  --exclude '.phpunit.result.cache' \
  --exclude '/tests/' \
  --exclude '/phpunit.xml' \
  "${src}/" "${dest}/"
