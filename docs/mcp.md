# DarsPack MCP (Model Context Protocol) Server

DarsPack ships a headless MCP server, `darspack-mcp`, so AI clients
(OpenCode, Claude Code, Claude Desktop, Cursor, VS Code, and any other
MCP client) can read and organize the local library over stdio: look up
files, preview their text, classify the unclassified ones, and export
packages or backups. It never opens a window and never touches the
network; it talks to the same library folder as the desktop app.

---

## 1. One-prompt setup inside the app (recommended)

1. In DarsPack press **F1** (or the help button in the sidebar).
2. In the **اتصال عامل هوش مصنوعی** section, press
   **کپی متن اتصال برای عامل هوش مصنوعی**.
3. Paste the copied text as the next message to your client.

The text is generated on the spot with this machine's real paths —
the server executable next to the running app and the library folder
the app currently opens — so the command in it already works and
there is nothing to edit. The text walks the receiving client through
registering the server, running `--selftest`, and confirming the
connection with `darspack_get_stats`.

A client that can run shell commands can also print the same text
itself:

```bash
"darspack-mcp.exe" --print-agent-prompt
```

The server binary next to the app is the file to name in every
command below. When a shell cannot find `darspack-mcp` by bare name,
use its full path.

---

## 2. The two executables (and why it matters)

| File | Kind | Purpose |
|---|---|---|
| `darspack.exe` / `darspack` | windowed | the Tauri desktop app |
| `darspack-mcp.exe` / `darspack-mcp` | console | the MCP server over stdio |

The installers and the portable archives ship the server next to
the app: the Tauri CLI bundles every binary target of the package,
which includes the sidecar. Configurations must point at the
server:

- the windowed app has no usable stdin/stdout, so stdio clients
  would wait forever;
- pointing a client at the app executable opens the desktop window
  instead of a server.

`src-tauri/src/core/mcp_launch.rs` resolves the working command once;
the help window, `--print-config`, `--print-agent-prompt` and
`--selftest` all describe that same command. Those reports resolve
the configured library the same way the server does, so a printed
config follows a library moved in the desktop app. A server that is
already running keeps the library it started with: restart it after
changing the library folder in the app.

---

## 3. Verify before anything else

`--selftest` is side-effect free (it never creates or migrates a
library) and exits `0` when the server is usable:

```bash
"darspack-mcp.exe" --selftest
```

```json
{
  "ok": true,
  "server": "darspack-mcp",
  "version": "0.1.0",
  "protocol_versions": ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"],
  "launch_mode": "binary",
  "command": "C:\\...\\DarsPack Tauri\\darspack-mcp.exe --library C:\\...\\DarsPackTauriLibrary",
  "library": "C:\\Users\\<user>\\Documents\\DarsPackTauriLibrary",
  "library_exists": true,
  "tool_count": 16,
  "tools": [ "..." ],
  "checks": [ "..." ]
}
```

`"library_exists": false` is not an error — the app creates the
library on first run, and connecting first is fine.

---

## 4. Registering the server by client

### OpenCode (v2)

```bash
opencode.cmd mcp add darspack -- "C:\Program Files\DarsPack Tauri\darspack-mcp.exe" --library "C:\Users\<user>\Documents\DarsPackTauriLibrary"
```

Use `opencode.cmd` on Windows, not `opencode` from PowerShell: the
`opencode.ps1` shim drops the `--` separator and the CLI then
answers `Unrecognized flag: --library`.

The config file is the most reliable route because it has no shell
quoting at all. Note the shape: OpenCode uses `mcp.servers` and a
**single joined command array**, not `mcpServers`:

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "darspack": {
        "type": "local",
        "command": [
          "C:\\Program Files\\DarsPack Tauri\\darspack-mcp.exe",
          "--library",
          "C:\\Users\\<user>\\Documents\\DarsPackTauriLibrary"
        ]
      }
    }
  }
}
```

### Claude Code

```bash
claude mcp add darspack -- "C:\Program Files\DarsPack Tauri\darspack-mcp.exe" --library "C:\Users\<user>\Documents\DarsPackTauriLibrary"
```

### Claude Desktop

Windows: `%APPDATA%\Claude\claude_desktop_config.json`.
Linux: `~/.config/Claude/claude_desktop_config.json`.

```json
{
  "mcpServers": {
    "darspack": {
      "command": "C:\\Program Files\\DarsPack Tauri\\darspack-mcp.exe",
      "args": ["--library", "C:\\Users\\<user>\\Documents\\DarsPackTauriLibrary"]
    }
  }
}
```

### Cursor

`%USERPROFILE%\.cursor\mcp.json` (global) or `.cursor/mcp.json`
(project) on Windows; `~/.cursor/mcp.json` on Linux — same
`mcpServers` block as above.

### VS Code

`.vscode/mcp.json`, under `servers`, with `"type": "stdio"` added:

```json
{
  "servers": {
    "darspack": {
      "type": "stdio",
      "command": "C:\\Program Files\\DarsPack Tauri\\darspack-mcp.exe",
      "args": ["--library", "C:\\Users\\<user>\\Documents\\DarsPackTauriLibrary"]
    }
  }
}
```

### Anything else

Merge the `mcpServers` block into whatever your client calls its
server list. Keep the command and arguments unchanged — those values
are the resolved part. `darspack-mcp --print-config` (and
`--print-config --format opencode`) prints the same blocks with this
machine's paths filled in.

---

## 5. Running the server by hand

Installed or portable build:

```bash
"darspack-mcp.exe" --library "D:\School\DarsPackTauriLibrary"
```

From a source build, the binary target produces the same executable:

```bash
cargo build --release --bin darspack-mcp
"target\release\darspack-mcp.exe" --library "D:\School\DarsPackTauriLibrary"
```

Library resolution order: `--library` flag or positional path →
`DARSPACK_LIBRARY` environment variable → the library configured in
the desktop app's settings → a `library` entry in `settings.json`
inside the default library folder → the default folder
(`Documents\DarsPackTauriLibrary`, or the XDG documents folder on
Linux). The generated configurations always pass `--library`
explicitly with the currently configured folder.

---

## 6. Available tools (16)

| Tool | Purpose |
|---|---|
| `darspack_get_stats` | File count, total size, dedup savings, per-subject/per-kind breakdown. Call first. |
| `darspack_list_subjects` | Registered subjects (درس‌ها) with counts |
| `darspack_add_subject` | Register a missing subject before classifying into it |
| `darspack_get_unclassified_files` | Files still missing a subject — the work queue |
| `darspack_search_files` | Persian-normalized search with subject/kind filters |
| `darspack_preview_file` | Text/metadata excerpt to deduce subject and chapter |
| `darspack_classify_file` | Set subject, chapter, lesson, kind, school year, tags, note |
| `darspack_batch_classify` | Same, for many files in one call |
| `darspack_import_file` | Copy a file from disk into the library and catalog it |
| `darspack_check_duplicates` | Exact duplicate groups (R1) and version conflicts (R2) |
| `darspack_trash_file` | Move a file to the reversible `.trash` |
| `darspack_list_trash` | List what is currently in the trash |
| `darspack_restore_trash_file` | Restore an item from the trash |
| `darspack_export_package` | Portable `.zip` study package with manifest + offline HTML index |
| `darspack_verify_package` | Verify manifest and SHA-256 hashes of a package |
| `darspack_backup_library` | Full-library backup ZIP with a catalog snapshot |

Read-only tools carry `"annotations": {"readOnlyHint": true}` so
clients can auto-approve them: `darspack_list_subjects`,
`darspack_get_unclassified_files`, `darspack_search_files`,
`darspack_preview_file`, `darspack_list_trash`,
`darspack_check_duplicates`, `darspack_verify_package`,
`darspack_get_stats`. `initialize` also returns `instructions`,
which clients such as OpenCode and Claude add to the system prompt;
that is how a client learns the catalog rules without being told
twice.

> **Safety:** duplicates and conflicts are **flagged, never merged
> or deleted**; trash is reversible; permanent deletion stays in
> the desktop app. `darspack_delete_*` tools deliberately do not
> exist. Persian text is normalized automatically (ي/ی, ك/ک, ZWNJ,
> Persian and Latin digits), so `فصل ۳`, `فصل 3` and `رياضي` all
> match.

---

## 7. Protocol notes

- **Transport:** stdio, newline-delimited JSON-RPC 2.0. Batches are
  accepted; notifications never get a reply.
- **Versions:** `initialize` echoes the client's revision when it is
  one of `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`;
  otherwise it answers with `2025-06-18`.
- **Capabilities:** `tools` only. `resources/list`,
  `resources/templates/list` and `prompts/list` still answer with
  empty lists instead of errors, because some clients probe them
  unconditionally.
- **stdout is reserved for the protocol.** Diagnostics go to stderr;
  a stray non-JSON line on stdout makes most clients drop the
  connection.
- **No network.** The client reaches the library directly; the LAN
  phone server is unrelated and still opt-in.
- Every CI build job smoke-tests the built binary over real pipes
  (`scripts/mcp_smoke.py`: version, selftest, both config formats,
  the printed setup prompt, then initialize/tools-list/ping with
  all 16 tools).

---

## 8. Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| Client connects, then immediately disconnects | Command points at the windowed app executable (no usable stdio) | Point it at `darspack-mcp.exe` / `darspack-mcp` |
| A DarsPack window opens when the client starts | Same cause as above | Regenerate the setup text from the help window (F1) |
| `darspack-mcp` not found next to the app | Installer predates the bundled sidecar, or a partial copy of a portable archive | Update or reinstall; portable archives ship both executables |
| `Unrecognized flag: --library` from `opencode mcp add` | The `opencode.ps1` shim dropped the `--` separator | Use `opencode.cmd ...`, or paste the JSON block |
| Config ignored silently in OpenCode | `mcpServers` pasted into `opencode.json` | Use `mcp.servers` with a joined `command` array |
| Tools report an empty library while the app shows files | A hand-written config passes a `--library` folder different from the app's configured folder | Regenerate the setup text from the help window, or fix `--library` |
| Tool calls return `{"error": ...}` | Wrong `file_id`, or the library sits on a disconnected drive | Call `darspack_get_stats`, re-check ids |
