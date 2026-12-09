#!/usr/bin/env python3
"""
Copy the canonical wire contract fixtures into every consumer, or check the copies.

contract/wire/v1/ at the monorepo root is the one editable copy. Each consumer package
keeps its own synced copy so it stays self-contained after the package split:

  packages/laravel-capabilities/tests/Fixtures/wire/v1/
  packages/capabilities-cli/internal/api/testdata/wire/v1/
  packages/laravel-capabilities-rust/tests/fixtures/wire/v1/

Usage:
  python3 tools/sync_wire_fixtures.py           # write every copy
  python3 tools/sync_wire_fixtures.py --check   # exit 1 when any copy differs (CI)
  python3 tools/sync_wire_fixtures.py --root /path/to/monorepo
"""

from __future__ import annotations

import argparse
import filecmp
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

SOURCE = Path("contract/wire/v1")

CONSUMERS = (
    Path("packages/laravel-capabilities/tests/Fixtures/wire/v1"),
    Path("packages/capabilities-cli/internal/api/testdata/wire/v1"),
    Path("packages/laravel-capabilities-rust/tests/fixtures/wire/v1"),
)


def _files(directory: Path) -> set[Path]:
    if not directory.is_dir():
        return set()
    return {p.relative_to(directory) for p in directory.rglob("*") if p.is_file()}


def diff(source: Path, copy: Path) -> list[str]:
    """Relative paths that are missing, extra, or different in `copy`."""
    want = _files(source)
    have = _files(copy)
    problems = [f"missing {p}" for p in sorted(want - have)]
    problems += [f"extra {p}" for p in sorted(have - want)]
    for rel in sorted(want & have):
        if not filecmp.cmp(source / rel, copy / rel, shallow=False):
            problems.append(f"differs {rel}")
    return problems


def sync(root: Path) -> list[Path]:
    """Replace every consumer copy with the canonical directory. Returns the copies written."""
    source = root / SOURCE
    if not source.is_dir():
        raise FileNotFoundError(f"{source} does not exist")
    written = []
    for consumer in CONSUMERS:
        target = root / consumer
        if target.exists():
            shutil.rmtree(target)
        shutil.copytree(source, target)
        written.append(target)
    return written


def check(root: Path) -> dict[Path, list[str]]:
    """Map each consumer copy that differs from the canonical directory to its problems."""
    source = root / SOURCE
    if not source.is_dir():
        raise FileNotFoundError(f"{source} does not exist")
    drift = {}
    for consumer in CONSUMERS:
        problems = diff(source, root / consumer)
        if problems:
            drift[consumer] = problems
    return drift


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[1])
    parser.add_argument("--check", action="store_true", help="exit 1 when any copy differs")
    parser.add_argument("--root", type=Path, default=ROOT, help="monorepo root")
    args = parser.parse_args(argv)

    try:
        if args.check:
            drift = check(args.root)
            if drift:
                for consumer, problems in drift.items():
                    print(f"{consumer} differs from {SOURCE}:", file=sys.stderr)
                    for problem in problems:
                        print(f"  {problem}", file=sys.stderr)
                print("Run: python3 tools/sync_wire_fixtures.py", file=sys.stderr)
                return 1
            print(f"{len(CONSUMERS)} copies match {SOURCE}")
            return 0

        for target in sync(args.root):
            print(f"synced {target.relative_to(args.root)}")
        return 0
    except FileNotFoundError as e:
        print(str(e), file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
