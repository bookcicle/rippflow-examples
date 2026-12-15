#!/usr/bin/env python3
"""End-to-end contract tests for the Native Handler reference suite (Rust, TypeScript, Python)."""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

NATIVE_ROOT = pathlib.Path(__file__).resolve().parent


class NativeHandlerReferenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmpdir = tempfile.TemporaryDirectory(prefix="rf-native-ref-")
        cls.rust_bin = pathlib.Path(cls._tmpdir.name) / "rippflow-native-reference-handler"
        subprocess.run(
            [
                "rustc",
                "--edition=2021",
                str(NATIVE_ROOT / "rust" / "src" / "main.rs"),
                "-o",
                str(cls.rust_bin),
            ],
            check=True,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls._tmpdir.cleanup()

    def _run(self, cmd: list[str], payload: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            cmd,
            input=payload,
            text=True,
            capture_output=True,
            timeout=30,
        )

    def _assert_contract(self, name: str, cmd: list[str], expected_runtime: str) -> None:
        ok = self._run(
            cmd,
            json.dumps({"phase": "score", "input": {"orderId": "ord-101"}}),
        )
        self.assertEqual(ok.returncode, 0, f"{name} completed stderr={ok.stderr}")
        ok_doc = json.loads(ok.stdout)
        self.assertEqual(ok_doc["status"], "completed")
        self.assertEqual(ok_doc["output"]["runtime"], expected_runtime)
        self.assertTrue(ok_doc["output"]["accepted"])

        rework = self._run(
            cmd,
            json.dumps({"phase": "score", "input": {"orderId": "ord-102", "requireRework": True}}),
        )
        self.assertEqual(rework.returncode, 0, f"{name} rework stderr={rework.stderr}")
        rw_doc = json.loads(rework.stdout)
        self.assertEqual(rw_doc["status"], "rework")
        self.assertFalse(rw_doc["output"]["accepted"])

        fail = self._run(
            cmd,
            json.dumps({"phase": "score", "input": {"orderId": "ord-103", "forceError": True}}),
        )
        self.assertNotEqual(fail.returncode, 0, f"{name} forceError must exit non-zero")

        bad = self._run(cmd, "")
        self.assertNotEqual(bad.returncode, 0, f"{name} empty stdin must fail closed")

    def test_rust_native_handler_contract(self) -> None:
        self._assert_contract("rust", [str(self.rust_bin)], "rust-native")

    def test_typescript_native_handler_contract(self) -> None:
        self._assert_contract(
            "typescript",
            ["node", str(NATIVE_ROOT / "typescript" / "handler.ts")],
            "typescript-native",
        )

    def test_python_native_handler_contract(self) -> None:
        self._assert_contract(
            "python",
            [sys.executable, str(NATIVE_ROOT / "python" / "handler.py")],
            "python-native",
        )


if __name__ == "__main__":
    unittest.main()
