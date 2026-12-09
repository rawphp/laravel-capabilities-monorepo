"""Unit tests for tools/sync_wire_fixtures.py.

Hermetic: temporary directories only. Does not touch the monorepo's fixture copies.
"""

from __future__ import annotations

import importlib.util
import io
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parents[1]
SYNC_PATH = TOOLS_DIR / "sync_wire_fixtures.py"


def load_sync():
    spec = importlib.util.spec_from_file_location("sync_wire_fixtures", SYNC_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules["sync_wire_fixtures"] = mod
    spec.loader.exec_module(mod)
    return mod


sync = load_sync()


class SyncWireFixturesTest(unittest.TestCase):
    def _source(self, root: Path) -> Path:
        src = root / "contract/wire/v1"
        (src / "cases").mkdir(parents=True)
        (src / "schemas").mkdir()
        (src / "README.md").write_text("# v1\n", encoding="utf-8")
        (src / "cases/health.json").write_text('{"name": "health"}\n', encoding="utf-8")
        (src / "schemas/php.json").write_text("{}\n", encoding="utf-8")
        return src

    def _run(self, *args: str) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = sync.main(list(args))
        return code, out.getvalue(), err.getvalue()

    def test_consumers_are_the_php_core_go_cli_and_rust_crate_copies(self):
        self.assertEqual(
            [str(c) for c in sync.CONSUMERS],
            [
                "packages/laravel-capabilities/tests/Fixtures/wire/v1",
                "packages/capabilities-cli/internal/api/testdata/wire/v1",
                "packages/laravel-capabilities-rust/tests/fixtures/wire/v1",
            ],
        )

    def test_sync_copies_the_whole_directory_into_every_consumer(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._source(root)
            code, out, _ = self._run("--root", str(root))
            self.assertEqual(code, 0)
            for consumer in sync.CONSUMERS:
                self.assertEqual(
                    (root / consumer / "cases/health.json").read_text(encoding="utf-8"),
                    '{"name": "health"}\n',
                )
                self.assertTrue((root / consumer / "schemas/php.json").is_file())
                self.assertIn(str(consumer), out)

    def test_check_passes_after_sync(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._source(root)
            sync.sync(root)
            code, out, _ = self._run("--check", "--root", str(root))
            self.assertEqual(code, 0)
            self.assertIn("3 copies match", out)

    def test_check_fails_when_a_copy_differs(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._source(root)
            sync.sync(root)
            copy = root / sync.CONSUMERS[1] / "cases/health.json"
            copy.write_text("{}\n", encoding="utf-8")
            code, _, err = self._run("--check", "--root", str(root))
            self.assertEqual(code, 1)
            self.assertIn("differs cases/health.json", err)

    def test_check_compares_content_not_size_or_mtime(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            src = self._source(root)
            sync.sync(root)
            original = src / "cases/health.json"
            copy = root / sync.CONSUMERS[0] / "cases/health.json"
            copy.write_text('{"name": "hEalth"}\n', encoding="utf-8")
            stat = original.stat()
            os.utime(copy, ns=(stat.st_atime_ns, stat.st_mtime_ns))
            self.assertEqual(copy.stat().st_size, stat.st_size)
            self.assertEqual(sync.check(root), {sync.CONSUMERS[0]: ["differs cases/health.json"]})

    def test_check_fails_on_a_missing_or_extra_file(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            src = self._source(root)
            sync.sync(root)
            (src / "cases/list.json").write_text("{}\n", encoding="utf-8")
            (root / sync.CONSUMERS[0] / "cases/stale.json").write_text("{}\n", encoding="utf-8")
            drift = sync.check(root)
            self.assertEqual(
                drift[sync.CONSUMERS[0]], ["missing cases/list.json", "extra cases/stale.json"]
            )
            self.assertEqual(drift[sync.CONSUMERS[1]], ["missing cases/list.json"])

    def test_check_fails_when_a_consumer_copy_is_absent(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._source(root)
            code, _, err = self._run("--check", "--root", str(root))
            self.assertEqual(code, 1)
            self.assertIn("missing README.md", err)

    def test_sync_removes_files_dropped_from_the_source(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            src = self._source(root)
            sync.sync(root)
            (src / "cases/health.json").unlink()
            sync.sync(root)
            self.assertEqual(sync.check(root), {})
            self.assertFalse((root / sync.CONSUMERS[0] / "cases/health.json").exists())

    def test_missing_source_exits_2(self):
        with tempfile.TemporaryDirectory() as td:
            for args in (("--root", td), ("--check", "--root", td)):
                code, _, err = self._run(*args)
                self.assertEqual(code, 2)
                self.assertIn("does not exist", err)


if __name__ == "__main__":
    unittest.main()
