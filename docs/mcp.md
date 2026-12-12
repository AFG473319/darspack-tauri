# AI agent setup (MCP)

DarsPack ships a headless MCP server, `darspack-mcp`, so AI agents
(OpenCode, Claude, Cursor, …) can work with your library over stdio —
look up files, preview their text, classify the unclassified ones, and
export packages or backups. It never opens a window and never touches
the network; it talks to the same library folder as the desktop app.

## Where the binary is

Next to the app: `darspack-mcp.exe` on Windows, `darspack-mcp` on
Linux. The portable zips and installers include it.

## Verify it works (30 seconds)

```
"darspack-mcp.exe" --selftest
```

prints a JSON health report (`ok: true`, tool count, resolved library
path). Run this before writing any configuration.

## Claude Desktop / Cursor / VS Code

Add to your MCP config (adjust the path to where the app is installed):

```json
{
  "mcpServers": {
    "darspack": {
      "command": "C:\\Program Files\\DarsPack Tauri\\darspack-mcp.exe",
      "args": ["--library", "C:\\Users\\you\\Documents\\DarsPackTauriLibrary"]
    }
  }
}
```

## OpenCode

In `opencode.json`:

```json
{
  "mcp": {
    "servers": {
      "darspack": {
        "type": "local",
        "command": [
          "C:\\Program Files\\DarsPack Tauri\\darspack-mcp.exe",
          "--library",
          "C:\\Users\\you\\Documents\\DarsPackTauriLibrary"
        ]
      }
    }
  }
}
```

`darspack-mcp --print-config` (and `--print-config --format opencode`)
prints a ready-to-paste block for the machine it runs on.

## Which library opens

In order: the `--library` argument, the `DARSPACK_LIBRARY` environment
variable, the library configured in the desktop app's settings, a
`library` entry in `settings.json` inside the default library folder,
then the default folder (`Documents\DarsPackTauriLibrary`).

## Tools

Read-only (safe to auto-approve): `darspack_list_subjects`,
`darspack_get_unclassified_files`, `darspack_search_files`,
`darspack_preview_file`, `darspack_list_trash`,
`darspack_check_duplicates`, `darspack_verify_package`,
`darspack_get_stats`.

Writing: `darspack_add_subject`, `darspack_classify_file`,
`darspack_batch_classify`, `darspack_import_file`,
`darspack_trash_file`, `darspack_restore_trash_file`,
`darspack_export_package`, `darspack_backup_library`.

Safety by design: duplicates and conflicts are **flagged, never merged
or deleted**; trash is reversible; permanent deletion stays in the GUI.
Persian text is normalized automatically (ي/ی, ك/ک, ZWNJ, Persian and
Latin digits), so `فصل ۳`, `فصل 3` and `رياضي` all match.
