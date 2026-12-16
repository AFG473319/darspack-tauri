# Known limitations

Honest list, updated whenever a real flaw is found.

## Feature status

- **Import and trash are wired:** native multi-file and folder
  pickers, copy-in + SHA-256 at import, duplicates skipped (recorded
  in `import_skips`), filename suggestions, and a classification
  review dialog. Not yet: the Python app's «keep anyway» override for
  a skipped duplicate. Opt-in content detection is covered below.
- **The school year stamped at a desktop import is computed by the
  frontend** (webview Persian calendar) and passed to the core.
- **Packages and backup are wired** (export/verify/import, exam packs,
  backup + restore-to-empty-folder). Exports run synchronously in a
  blocking task — very large exports show no progress bar yet. A
  catalogued file whose stored copy is missing from disk is skipped and
  reported in the export result instead of aborting the export.
- **Opening a file uses a temporary copy.** Each open copies the stored
  file into a fresh folder under the system temp directory and hands
  that copy to the OS viewer, so a viewer saving in place cannot change
  the library master. Per-open folders under the app's temp root are
  removed best-effort once they are more than seven days old (a later
  open runs the sweep); a stored copy that is itself a symlink is
  refused instead of opened. Files with executable, script, or
  active-content names (HTML, SVG, XML, Flash-era SWF, and similar)
  open only after an explicit confirmation.
- **Availability flags refresh on demand.** Removing or restoring a
  stored file outside the app is picked up for a given row by a
  single-row lookup or metadata save, by LAN search results that
  include it, or for the whole catalog by the file listing, the sync
  manifest, library relocation, or the desktop backup snapshot. Until
  one of those runs, a row keeps its last stored availability flag.
- **LAN sharing is wired** (phone page + mobile sync, PIN + lockout,
  optional 30-minute auto-stop, on by default). Plain HTTP on the LAN
  without TLS, like the Python app.
- **Content detection is wired** (opt-in; desktop + package imports
  only, like the Python app). Plain-text sampling tries UTF-8 then
  Latin-1 (no cp1256 table); PDF text uses the same Tj/TJ stream
  scan as Python, so CID-font PDFs without a text layer fall back to
  the filename heuristic, also like Python.
- **MCP server is wired** (`darspack-mcp` sidecar binary, stdio JSON-RPC;
  see `docs/mcp.md`). It opens the configured library like the GUI,
  and the `--selftest` / `--print-config` / `--print-agent-prompt`
  reports resolve that same library. The installers ship the
  sidecar next to the app through the package's second `src/bin`
  target, which the Tauri CLI bundles automatically; the portable
  archives ship both executables. One packaging caveat: inside the
  Linux AppImage the sidecar only exists under the mounted AppImage
  path, which has no stable address for a client configuration — use
  the `.deb` or the portable tarball when a client must start the
  server from the AppImage build. Every CI build job also
  smoke-tests the actual binary over stdio (`scripts/mcp_smoke.py`:
  version, selftest, both config formats, the printed setup prompt,
  initialize/tools-list/ping with all 16 tools).
- **Feedback posts only when an endpoint is configured** (empty by
  default = local-only). The draft/entries live in the library folder;
  the optional POST runs on an async command with an 8-second timeout.
- **Moving or opening another library folder** is wired. Move copies
  catalogued files (hash-verified twice), the trash folders and the
  root feedback files into an empty or new folder, and switches only
  after the copy reopens and matches row for row; a failed move
  removes the partial destination. Open-as-library accepts a folder
  with a readable catalog, or an empty folder, and copies nothing.
  A non-empty destination is refused instead of overwritten, and the
  current folder is never deleted. Both operations are refused while
  LAN sharing is on, because the server keeps serving the folder it
  started on. A running MCP server does the same: restart it after
  changing the library folder so it re-reads the setting.
- **Drag-and-drop import** uses the dropped paths in the installed app;
  in the browser preview it can only report an import attempt.
- **Frontend preferences** (theme family/mode, language, font size) live
  in webview `localStorage`, not in the catalog's `settings.json` yet.
- **No lockfiles committed.** The workflows already install in frozen
  form when the lockfiles are present (`npm ci`, `cargo --locked` for
  the direct cargo steps); while `package-lock.json` and `Cargo.lock`
  are absent they fall back to resolving from the recorded version
  ranges, and the Tauri bundler steps resolve Cargo dependencies
  themselves either way.
- **`cargo fmt` is reported but not yet a gate** (non-blocking step in
  the check jobs), and `clippy` runs without `-D warnings`. Neither
  fails a build yet.
- **Stored relative library paths resolve against the config folder.**
  A relative `libraryPath` value in `settings.json` is read relative
  to the folder holding `settings.json` (and stored back in that
  absolute form on the next settings update), never relative to the
  process current folder, so the desktop app and the sidecar binary
  agree regardless of launch directory. A path passed directly to
  the sidecar binary is resolved by that binary's own rules.
- **An explicit library folder without a catalog is refused.** When
  settings name a folder that exists, holds other content, and has
  no `catalog.db`, opening fails with a clear error instead of
  creating a fresh empty catalog there. An explicit empty folder
  still becomes a library on first open, and the default folder
  keeps its create-on-open behaviour.
- **Settings writes are locked across processes.** Read-modify-write
  cycles hold an in-process lock plus a lock file in the config
  folder (bounded wait; a lock file older than ten seconds is treated
  as left behind and broken), then replace `settings.json` through a
  sibling temp file. A damaged settings file yields the same library
  folder on every surface: a readable `libraryPath` string is
  recovered the same way whether the file parses or not, and only
  the missing-folder error is specific to opening.
- **Export and backup destinations inside the library are refused**,
  as is a restore destination inside the current library folder.
  Feedback drafts are capped at 1 MiB of serialized JSON.
- **Jalali date display** in the UI uses the webview's built-in
  `Intl` Persian calendar. The Rust core's school-year helper uses the
  arithmetic 33-year leap cycle (exact for the current era; anchors
  1399/1403 leap are tested).
- **Unsigned binaries.** Windows SmartScreen will warn on first run;
  Linux packages are unsigned. Code signing is out of scope for now.
- **Browser preview mode** (outside Tauri) serves synthetic in-memory
  data only — labelled with a banner. It cannot read a real catalog.

## Measured performance

None yet — first numbers land with the first CI-built binaries, measured
by script and recorded here with their machine.
