#!/usr/bin/env python3
"""Enforce version agreement before anything is published.

The version lives in three files that must always agree:
- src-tauri/tauri.conf.json -> "version"
- src-tauri/Cargo.toml      -> [package] version
- package.json              -> "version"

Usage:
  python3 scripts/check_release_tag.py            # consistency only
  python3 scripts/check_release_tag.py v0.2.0     # also against the tag
  python3 scripts/check_release_tag.py v0.2.0-beta.1
      # pre-release tag: -alpha.N / -beta.N / -rc.N suffix is
      # checked for shape, and its base X.Y.Z must match the files
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path


TAG_RE = re.compile(r"^(\d+\.\d+\.\d+)(?:-(?:alpha|beta|rc)\.\d+)?$")


def fail(message: str) -> None:
    print(f"check_release_tag: {message}", file=sys.stderr)
    sys.exit(1)


def main() -> None:
    root = Path(__file__).resolve().parent.parent

    conf_path = root / "src-tauri" / "tauri.conf.json"
    cargo_path = root / "src-tauri" / "Cargo.toml"
    package_path = root / "package.json"
    if (
        not conf_path.is_file()
        or not cargo_path.is_file()
        or not package_path.is_file()
    ):
        fail("tauri.conf.json, Cargo.toml or package.json not found")

    conf_version = json.loads(conf_path.read_text(encoding="utf-8"))["version"]
    package_version = json.loads(package_path.read_text(encoding="utf-8"))[
        "version"
    ]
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

    if package_version != conf_version:
        fail(
            f"version mismatch: package.json has {package_version}, "
            f"tauri.conf.json has {conf_version}"
        )

    if len(sys.argv) > 1:
        # Strip exactly one leading "v": "vv1.2.3" is not a valid tag.
        tag = sys.argv[1][1:] if sys.argv[1].startswith("v") else sys.argv[1]
        tag_match = TAG_RE.match(tag)
        if tag_match is None or tag_match.group(1) != conf_version:
            fail(f"tag version {tag} does not match {conf_version}")

    print(f"check_release_tag: OK ({conf_version})")


if __name__ == "__main__":
    main()
