#!/usr/bin/env python3
"""Enforce version agreement before anything is published.

The version lives in two files that must always agree:
- src-tauri/tauri.conf.json -> "version"
- src-tauri/Cargo.toml      -> [package] version

Usage:
  python3 scripts/check_release_tag.py            # consistency only
  python3 scripts/check_release_tag.py v0.1.0     # also against the tag
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path


def fail(message: str) -> None:
    print(f"check_release_tag: {message}", file=sys.stderr)
    sys.exit(1)


def main() -> None:
    root = Path(__file__).resolve().parent.parent

    conf_path = root / "src-tauri" / "tauri.conf.json"
    cargo_path = root / "src-tauri" / "Cargo.toml"
    if not conf_path.is_file() or not cargo_path.is_file():
        fail("tauri.conf.json or Cargo.toml not found")

    conf_version = json.loads(conf_path.read_text(encoding="utf-8"))["version"]
    cargo_text = cargo_path.read_text(encoding="utf-8")
    package_section = re.search(
        r"\[package\](.*?)(?:\n\[|\Z)", cargo_text, re.DOTALL
    )
    match = package_section and re.search(
        r'(?m)^version\s*=\s*"([^"]+)"', package_section.group(1)
    )
    cargo_version = match.group(1) if match else None
    if cargo_version is None:
        fail("no [package] version found in Cargo.toml")

    if conf_version != cargo_version:
        fail(
            f"version mismatch: tauri.conf.json has {conf_version}, "
            f"Cargo.toml has {cargo_version}"
        )

    if len(sys.argv) > 1:
        tag = sys.argv[1].lstrip("v")
        if tag != conf_version:
            fail(f"tag version {tag} does not match {conf_version}")

    print(f"check_release_tag: OK ({conf_version})")


if __name__ == "__main__":
    main()
