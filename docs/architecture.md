# DarsPack Tauri — Architecture

A Tauri rewrite of the DarsPack desktop app (Windows + Linux): a Rust core
with a Vite + React frontend in a system webview. Offline-first,
Persian-first, no account, no telemetry.

**Compatibility is the contract.** This app opens the Python app's
libraries unchanged, and vice versa. The format specification lives in
the Python repo (`DarsPack/docs/architecture.md` §3–6 and its test suite);
this document records only what is specific to the Tauri implementation.
Any deviation is deliberate and recorded here together with its
migration path.

## Layout

```
src/                  React frontend (TypeScript, strict)
  App.tsx, main.tsx   top-level screens and entry point
  theme.ts, i18n.ts   theme tokens and UI strings
  styles.css          global styles
  components/         LibraryScreen, DetailPane, Sidebar, TitleBar and the
                      other screens/dialogs (ImportReviewModal, PackageModal,
                      SettingsScreen, ShareModal, StatsScreen, HistoryScreen,
                      TrashScreen, FeedbackModal, HelpModal, FileRow, ...)
  lib/                Tauri command wrappers (api.ts, with browser-preview
                      fallback), format.ts, normalize.ts, preview-scenes.ts,
                      sample.ts, theme-context.ts, types.ts, and other
                      shared helpers/tests beside them
  assets/fonts/       Vazirmatn (bundled, OFL)
  assets/icons/       Lucide SVGs (bundled, ISC)
  assets/logo.png     bundled logo image
src-tauri/
  Cargo.toml          package manifest (main binary + darspack-mcp binary)
  tauri.conf.json     app/bundle configuration and version
  build.rs            Tauri build script
  capabilities/       default capability permissions
  icons/              bundle icons (from the DarsPack repo)
  src/main.rs         executable entry point (calls darspack_lib::run)
  src/lib.rs          app entry: commands registration, plugins
  src/commands.rs     Tauri command handlers (thin: parse, call core, return)
  src/lan.rs          opt-in LAN HTTP server and phone page
  src/bin/
    darspack-mcp.rs   headless MCP sidecar binary (stdio JSON-RPC)
  src/core/
    mod.rs            core module list; UI-free, network-free logic
    normalize.rs      Persian match-key normalization (port of Python)
    schoolyear.rs     Jalali school-year label + leap-year cycle
    db.rs             SQLite schema (exact port), migrations, helpers
    dedup.rs          duplicate/conflict flagging (R1–R3)
    library.rs        paths, open/create, file queries, sample seeding
    settings.rs       settings.json loading/saving and library path
    suggest.rs        filename-based subject/chapter/kind suggestions
    detect.rs         content-based metadata detection from a text sample
    pdftext.rs        minimal PDF text scanning for detect.rs
    search.rs         catalog search with Persian match keys
    sync.rs           LAN sync manifest and fill-blanks-only merge
    package.rs        درس‌پک package export/verify/import and backup/restore
    stats.rs          library statistics shared with the stats screen
    feedback.rs       local-first feedback entries and optional online POST
    mcp_launch.rs     resolves the darspack-mcp path and builds its setup texts
docs/                 this file, dependencies.md, limitations.md, ci.md, mcp.md
scripts/              check_release_tag.py (version/tag check), mcp_smoke.py
                      (sidecar smoke test), screenshots/ (UI capture harness)
tests (frontend)      vitest specs beside the TypeScript helpers in
                      src/lib/ (normalize.test.ts, format.test.ts,
                      metadata.test.ts, batch.test.ts, selection.test.ts,
                      search.test.ts, sequential-save.test.ts)
tests (Rust)          inline #[cfg(test)] modules, mirroring Python test names
```

## How it fits together

- **Commands are stateless per call.** Each command opens the catalog at
  the configured library path (the settings override, or the default
  folder when none is set), ensures the schema (create-if-missing +
  ordered migrations via `PRAGMA user_version`, currently v3), checks
  the expected columns are present, runs its query, and closes.
  Commands that touch SQLite or disk run on a blocking task off the UI
  thread; the LAN status commands touch only in-memory state and stay
  synchronous. A library is tens of thousands of rows at most;
  correctness and simplicity beat connection pooling here. Commands
  re-resolve the configured root inside the blocking work and refuse
  to run when a library switch completed since the call started, so
  work never lands in the previous library by accident.
- **Opening a file** (`open_file`) resolves the stored path, checks the
  copy exists (and is not itself a symlink), and copies it into a fresh
  per-open folder under the system temp directory, keeping the stored
  name (and therefore its extension for file association); per-open
  folders older than seven days are reaped best-effort by later opens.
  The OS default viewer receives that copy, so an editor saving in
  place cannot change the library file behind the catalog's hash and
  size. Confirmation runs on the stored and original names before any
  copy is made: blocked extensions first, then active-content
  extensions (HTML family, SVG, XML, SWF), both requiring explicit
  confirmation before opening.
- **The catalog is the same SQLite database.** Same tables
  (`subjects`, `teachers`, `files`, `tags`, `file_tags`, `activity_log`,
  `hint_rules`, `hint_votes`, `import_skips`), same `files/000NNN.<ext>`
  storage, same `.trash/` + `.trash_meta/` sidecars. The **default
  folder is deliberately separate** — `DarsPackTauriLibrary` next to the
  Python app's folder (same Documents/XDG parent rules) — so running this
  app never opens or touches the Python app's library by default. Formats
  stay identical, so a library folder can be copied over deliberately and
  will open unchanged. Subjects are **not** preset-seeded — the Python
  app dropped that; subjects appear once used.
- **Availability flags.** Opening a catalog only opens it and ensures the
  schema, without statting every stored file. The `available` flag is
  refreshed by the paths that report it: `list_files` reconciles the
  whole catalog; `file_by_id` and metadata saves refresh one row; LAN
  search refreshes the rows it returns; the sync manifest, library
  relocation, and the desktop app's backup snapshot refresh all rows.
  Rows outside those paths keep their stored flag until a refresh.
- **Changing the library location.** The configured folder lives in
  `settings.json` in the OS config folder (`core/settings.rs`, written
  atomically under an in-process lock plus a cross-process lock file
  with a bounded wait and stale break; a damaged file still yields its
  library path when a readable one survives, on every surface alike,
  and an override naming a file falls back to the default). A relative
  stored override resolves against the config folder and is stored
  back absolute, never against the process current folder. An explicit
  folder that exists with other content but no `catalog.db` is refused
  rather than silently recreated as an empty library; an explicit
  empty folder and the default folder keep create-on-open. Two
  operations change it, and both validate before writing anything: *move* copies the library into an empty or new
  folder — catalogued files hash-verified on arrival, the trash
  folders and root feedback files copied, the catalog delivered by a
  `VACUUM INTO` snapshot, then the copy reopened and verified row for
  row before settings switch; a failed move removes its partial
  destination and leaves the old library untouched. *Open* switches
  without copying, accepting only a folder with a readable catalog or
  a completely empty folder. Same-folder and nested-folder choices
  are refused, a non-empty destination is never overwritten, and both
  operations are refused while LAN sharing is on (the server keeps
  serving the folder it started on). One location change runs at a
  time.
- **Flag, never touch.** `dedup.rs` computes per-file issue flags
  (exact-duplicate groups R1, same-name conflicts R2, same-content
  different-name R3) for display. Nothing is deleted or overwritten
  automatically, in the core or the UI.
- **Frontend state is the library snapshot.** `open_library` +
  `list_files` return the whole catalog (snippets: subjects with counts,
  files with tags and flags). Filtering/search happen in the frontend
  with the same normalization rules (`src/lib/normalize.ts`, a port of
  the mobile/Python match-key rules) so the UI stays instant; the Rust
  port exists so stored `name_norm` keys match either implementation.
- **Browser preview fallback.** When the app runs outside Tauri (plain
  `vite dev`), `src/lib/api.ts` serves the same shapes from an in-memory
  sample dataset and says so in a visible banner. It exists for
  development and screenshots; the shipped app always talks to Rust.

## Feature areas

### Shell and catalog

Full animated UI, real catalog open/create/migrate, file
listing/editing metadata, sample library seeding, trash listing, and
CI installers for Windows + Linux.

### Import and trash

Native file/folder pickers, copy-in + SHA-256 + duplicate skip at
import (the library's own `files/` store and root catalog files are
excluded as import material), filename suggestions (`core/suggest.rs`,
learned token→subject votes recorded on confirmed edits), and a classification
review dialog — the subject is only ever applied from that review,
never at import. Trash: delete-to-trash with metadata sidecars,
restore, empty. Delete, restore, purge, and empty return a
`BatchOutcome` (`done` count plus per-item failures), so a partly
completed batch reports each failure instead of collapsing into one
error; errors are returned only for failures before any change. The UI
refreshes after either outcome and reports failures in an error toast.

### Packages and backup

`core/package.rs` — export (whole library, selection, or exam-pack
filter), verify (manifest size guard, per-file size/SHA-256, extras
detection), package import (manifest metadata pre-fill only),
full-library backup (VACUUM INTO snapshot + stored-name package +
restore guide, including the trash files with their sidecars and
the feedback files at the library root) and restore into an empty
folder (verify-first, member sizes checked before extraction,
plain single-component member names only) which then becomes the
configured library via `core/settings.rs`. Export hashes the bytes
actually written, so a package always matches its own manifest. A
catalogued file whose stored copy is missing from disk is left out of
the package and reported in `missing`/`missingCount` instead of
aborting the export. A plain export never rewrites catalog rows; hash
syncing is reserved for the backup snapshot. Export, backup, and
  restore destinations inside the current library root are refused, so
  package output can never be ingested back as library content.

### LAN sharing and phone sync

`lan.rs` — a small `std::net` HTTP server bound only while sharing is on,
per-session 6-digit PIN (from the OS random source) with
per-address and session-wide failure budgets, optional 30-minute
auto-stop (armed by default, can be turned off for the session
before starting or while running; the deadline and the stop flag
are enforced in the request path, so steady traffic cannot keep
sharing alive and in-flight downloads end when sharing stops); the
embedded single-page phone client;
the Python §6 browser endpoints (`/api/search`, `/api/subjects`,
`/api/file/<id>` with Range resume, `/api/upload`) plus the phone
sync endpoints (`/api/sync-manifest`, `/api/sync-upload`,
`/api/sync-meta`) with fill-blanks-only merging in `core/sync.rs`;
search itself ported to `core/search.rs`. Uploaded bodies are staged
under the sender's filename and imported rows keep that exact name
(never the staging temp name).

### Content detection

`core/pdftext.rs` (zero-dependency PDF stream/title scanner,
FlateDecode via `flate2`) and `core/detect.rs` (Python-scored
subject/chapter/lesson/kind evidence from a bounded text sample: PDF
title+streams, Office XML parts, plain text). Opt-in via settings;
confident text values are stored, while filename hints and the detected
subject only ever reach the review dialog as pre-fill suggestions. Desktop
and package imports only, like the Python app. Desktop import stamps the
school year computed by the frontend; network and tool imports leave it
blank. `core/schoolyear.rs` provides the Rust Jalali helper.

### MCP server

`src/bin/darspack-mcp.rs` — a headless stdio JSON-RPC 2.0 binary
(16 tools, same names/shapes as the Python server), bundled beside
the app through the package's second `src/bin` target — the Tauri CLI
bundles every bin target of the package, so the sidecar needs no
extra bundler entry (declaring the same file under
`bundle.externalBin` as well would install it twice and fail MSI
packaging). `core/mcp_launch.rs` resolves the sidecar path and the
configured library once and builds the setup prompt and client
configs shared by the help window and the CLI: `--selftest` prints a
side-effect-free health report, `--print-config` prints
ready-to-paste client configs, and `--print-agent-prompt` prints the
one-prompt setup text. The help window (F1) copies that same text
with this machine's paths already filled in.

### Statistics, history, help, and feedback

Statistics + activity-history screens, in-app help center (MCP setup
prompt and shortcuts), local-first feedback (`feedback.jsonl` +
pending queue, opt-in online POST from an async command), keyboard
shortcuts (Ctrl+F/O/E, F1, F5, Esc; all except Esc stay off while
typing or while a modal is open), sortable list,
drag-and-drop import, and library relocation (copy + SHA-256
verification before switching the configured path).

### Visual design

The shell reads as a notebook rather than a dashboard — a flat
navigation column with an accent bar on the active stop, a warm paper
content field, a ruled file list, a ledger strip for statistics, and a
single Vazirmatn type scale. State is shown directly: selected
controls use a solid fill or border, indicators are static, and there
are no sliding highlights. Motion only answers actions; the four colour
families remain.

### Rounded shell and themed title bar

One soft radius scale (6, 8, 10, 14 and 18 px, with full round kept for
dots and circles) is used for controls, sheets and cards; the window
runs frameless with a custom title bar drawn from the active theme
tokens (drag region plus minimize/maximize/close, permission-scoped in
`capabilities/default.json`; the webview additionally runs under a
restrictive Content Security Policy — self-only scripts and styles,
inline style attributes only, no objects or framing — so page
content stays separate from the command surface); a persistent
banner mirrors the Python
app's LAN indicator while sharing is on, with the auto-off countdown
fed by `LanInfo.expiresAt` when armed; the share dialog lays PIN,
addresses and QR side by side so it fits without scrolling. The MCP
sidecar is smoke-tested over real stdio in the CI check and build
jobs (`scripts/mcp_smoke.py`).

### Paper-and-ink pass

One coherent system replaces the layered notebook and rounded passes. A
flat surface column holds navigation in two groups (library stops, then
housekeeping), the content field is warm paper, and a ledger strip
carries the four figures without icon cards. Sort and subject triggers
name their field, the four package/backup actions sit as quiet text
buttons at the end of the filter row, and each file row shows a kind
glyph with a short meta line (subject, chapter/lesson, size, date).
Names and sizes are isolated with `<bdi>` / `dir="ltr"` so mixed
Persian–Latin text keeps row alignment. Controls share one radius scale
(text buttons are no longer pills), accent text uses a dedicated
`accentInk` token so every family clears WCAG AA in both modes, and
headings carry no letter-spacing in Persian. Decorative loops, count-up
springs and hover scaling are gone; motion is limited to 120–180 ms
ease-out state transitions. Dialogs drop the tinted header band, the
trash restore action is labelled, and the detail pane clears the top bar
and the LAN banner.

Dialogs also carry a corner close button (with a localised label), and
the first-run empty state is text-led: a short heading, one sentence on
what happens to the files, the add-files action first and the sample
files action second, with no illustration. The theme picker shows three
plain swatches per family instead of a miniature mockup, settings and
statistics headings are plain text, and the LAN banner uses a static
status dot and a flat loading skeleton instead of pulsing or shimmering
loops. Interface copy is written in plain second person; keyboard
shortcut names are translated rather than hardcoded.
