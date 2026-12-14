#!/usr/bin/env python3
"""Smoke-test the built darspack-mcp sidecar binary.

The Rust unit tests drive the server in-process. This script exercises
the real binary the way a client does: --version, --selftest,
--print-config (both formats), --print-agent-prompt, then a live
stdio JSON-RPC session
(initialize -> notifications/initialized -> tools/list -> ping) over
pipes, against a throwaway empty library folder. Any mismatch exits
non-zero so CI fails instead of shipping a broken sidecar.

Usage: python3 scripts/mcp_smoke.py <path-to-darspack-mcp-binary>
"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

EXPECTED_TOOLS = {
    "darspack_list_subjects",
    "darspack_get_unclassified_files",
    "darspack_search_files",
    "darspack_preview_file",
    "darspack_list_trash",
    "darspack_check_duplicates",
    "darspack_verify_package",
    "darspack_get_stats",
    "darspack_add_subject",
    "darspack_classify_file",
    "darspack_batch_classify",
    "darspack_import_file",
    "darspack_trash_file",
    "darspack_restore_trash_file",
    "darspack_export_package",
    "darspack_backup_library",
}


def fail(message):
    print(f"MCP SMOKE FAILED: {message}", file=sys.stderr)
    sys.exit(1)


def run_text(binary, *args):
    proc = subprocess.run(
        [binary, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=60,
    )
    if proc.returncode != 0:
        fail(
            f"`{binary} {' '.join(args)}` exited {proc.returncode}: "
            f"{proc.stderr.strip() or proc.stdout.strip()}"
        )
    return proc.stdout


def run_json(binary, *args):
    out = run_text(binary, *args)
    try:
        return json.loads(out)
    except json.JSONDecodeError as exc:
        fail(f"`{binary} {' '.join(args)}` did not print JSON: {exc}\n{out}")


def main():
    if len(sys.argv) != 2:
        fail("expected exactly one argument: the darspack-mcp binary path")
    binary = sys.argv[1]
    if not Path(binary).is_file():
        fail(f"binary not found: {binary}")

    version = run_text(binary, "--version").strip()
    if not version.startswith("darspack-mcp "):
        fail(f"unexpected --version output: {version!r}")
    print(f"version: {version}")

    with tempfile.TemporaryDirectory(prefix="darspack-mcp-smoke-") as tmp:
        # --selftest against a real (empty) library folder.
        report = run_json(binary, "--selftest", "--library", tmp)
        if report.get("ok") is not True:
            fail(f"selftest ok != true: {report}")
        if report.get("tool_count") != len(EXPECTED_TOOLS):
            fail(f"selftest tool_count {report.get('tool_count')} "
                 f"!= {len(EXPECTED_TOOLS)}")
        if set(report.get("tools", [])) != EXPECTED_TOOLS:
            fail(f"selftest tools mismatch: {sorted(report.get('tools', []))}")
        print(f"selftest ok: {report['tool_count']} tools")

        # --print-config in both formats must point at a real binary.
        cfg = run_json(binary, "--print-config", "--library", tmp)
        command = cfg.get("mcpServers", {}).get("darspack", {}).get("command", "")
        if not command or not Path(command).is_file():
            fail(f"--print-config command does not exist: {command!r}")
        cfg_oc = run_json(
            binary, "--print-config", "--format", "opencode", "--library", tmp
        )
        argv = cfg_oc.get("mcp", {}).get("servers", {}).get("darspack", {}).get("command", [])
        if not argv or not Path(argv[0]).is_file():
            fail(f"--print-config (opencode) command does not exist: {argv!r}")
        print("print-config ok (mcp + opencode)")

        # --print-agent-prompt must carry this machine's resolved
        # command, the library just passed, and the verify steps.
        prompt = run_text(binary, "--print-agent-prompt", "--library", tmp)
        for needle in (
            "darspack-mcp",
            "--library",
            tmp,
            "--selftest",
            "--print-config",
            "mcp add darspack",
            "mcpServers",
            "darspack_get_stats",
            "darspack_backup_library",
        ):
            if needle not in prompt:
                fail(f"agent prompt is missing {needle!r}")
        print("print-agent-prompt ok")

        # Live stdio JSON-RPC session over pipes.
        requests = [
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-03-26"},
            },
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "ping"},
        ]
        payload = "\n".join(json.dumps(r) for r in requests) + "\n"
        proc = subprocess.run(
            [binary, "--library", tmp],
            input=payload,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=60,
        )
        if proc.returncode != 0:
            fail(f"stdio server exited {proc.returncode}: {proc.stderr.strip()}")
        replies = {}
        for line in proc.stdout.splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                fail(f"server printed a non-JSON line: {line!r}")
            if "id" in msg:
                replies[msg["id"]] = msg
        if set(replies) != {1, 2, 3}:
            fail(f"expected replies for ids 1,2,3, got {sorted(replies)}")

        init = replies[1].get("result", {})
        if init.get("serverInfo", {}).get("name") != "darspack-mcp":
            fail(f"initialize serverInfo mismatch: {init}")
        if init.get("protocolVersion") != "2025-03-26":
            fail(f"initialize did not echo the protocol version: {init}")

        tools = replies[2].get("result", {}).get("tools", [])
        names = {t.get("name") for t in tools}
        if names != EXPECTED_TOOLS:
            fail(f"tools/list mismatch: missing={sorted(EXPECTED_TOOLS - names)} "
                 f"extra={sorted(names - EXPECTED_TOOLS)}")

        if replies[3].get("result") != {}:
            fail(f"ping should answer with an empty result: {replies[3]}")
        print("stdio session ok: initialize + tools/list (16) + ping")

    print("MCP SMOKE OK")


if __name__ == "__main__":
    main()
