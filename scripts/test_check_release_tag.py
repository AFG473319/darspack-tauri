#!/usr/bin/env python3
"""Tests for scripts/check_release_tag.py.

Runs the checker as a subprocess against the version files in this
repository and covers the tag argument handling: exactly one leading
``v`` is stripped, and a tag whose base version differs from the
version files is rejected.
"""

import json
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "check_release_tag.py"


def file_version() -> str:
    package = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
    return package["version"]


def run_checker(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        cwd=ROOT,
        check=False,
    )


class CheckReleaseTagTests(unittest.TestCase):
    def test_consistency_only(self) -> None:
        result = run_checker()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_single_leading_v_is_stripped(self) -> None:
        result = run_checker(f"v{file_version()}")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_two_leading_v_are_rejected(self) -> None:
        result = run_checker(f"vv{file_version()}")
        self.assertNotEqual(result.returncode, 0)

    def test_mismatched_tag_is_rejected(self) -> None:
        version = file_version()
        mismatch = next(
            candidate
            for candidate in ("0.0.0", "999.999.999", "1.2.3")
            if candidate != version
        )
        result = run_checker(f"v{mismatch}")
        self.assertNotEqual(result.returncode, 0)

    def test_prerelease_suffix_matches_base_version(self) -> None:
        result = run_checker(f"v{file_version()}-beta.1")
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
