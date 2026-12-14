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
  components/         screens and shared widgets
  lib/                Tauri command wrappers (+ browser-preview fallback),
                      text formatting, i18n strings
  assets/fonts/       Vazirmatn (bundled, OFL)
  assets/icons/       Lucide SVGs (bundled, ISC)
src-tauri/
  src/lib.rs          app entry: commands registration, plugins
  src/commands.rs     Tauri command handlers (thin: parse, call core, return)
  src/core/
    normalize.rs      Persian match-key normalization (port of Python)
    schoolyear.rs     Jalali school-year label + leap-year cycle
    db.rs             SQLite schema (exact port), migrations, helpers
    dedup.rs          duplicate/conflict flagging (R1–R3)
    library.rs        paths, open/create, file queries, sample seeding
  icons/              bundle icons (from the DarsPack repo)
docs/                 this file, dependencies.md, limitations.md, ci.md
scripts/              check_release_tag.py
tests (frontend)      vitest specs for the JS ports (normalize, format)
tests (Rust)          inline #[cfg(test)] modules, mirroring Python test names
```

## How it fits together

- **Commands are stateless per call.** Each command opens the catalog at
  the configured library path (the settings override, or the default
  folder when none is set), ensures the schema (create-if-missing +
  ordered migrations via `PRAGMA user_version`, currently v2), runs its
  query, and closes.
- **Opening a file** (`open_file`) resolves the stored path, checks the
  copy exists, and hands it to the OS default viewer. A library is tens of thousands of rows at most;
  correctness and simplicity beat connection pooling here.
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
- **Changing the library location.** The configured folder lives in
  `settings.json` in the OS config folder (`core/settings.rs`, written
  atomically; a damaged file still yields its library path when a
  readable one survives, and an override naming a file falls back to
  the default). Two operations change it, and both validate before
  writing anything: *move* copies the library into an empty or new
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
  with the same normalization rules (`src/lib/normalize.js`, a port of
  the mobile/Python match-key rules) so the UI stays instant; the Rust
  port exists so stored `name_norm` keys match either implementation.
- **Browser preview fallback.** When the app runs outside Tauri (plain
  `vite dev`), `src/lib/api.js` serves the same shapes from an in-memory
  sample dataset and says so in a visible banner. It exists for
  development and screenshots; the shipped app always talks to Rust.

## Milestones

1. **Shell + skeleton:** full animated UI, real catalog
   open/create/migrate, file listing/editing metadata, sample library
   seeding, trash listing, CI installers for Windows + Linux.
2. **Import + trash:** native file/folder pickers,
   copy-in + SHA-256 + duplicate skip at import, filename suggestions
   (`core/suggest.rs`, learned token→subject votes recorded on confirmed
   edits), classification review dialog — the subject is only ever
   applied from that review, never at import. Trash: delete-to-trash
   with metadata sidecars, restore, empty.
3. **Packages + backup:** `core/package.rs` — export
   (whole library, selection, or exam-pack filter), verify (manifest
   size guard, per-file size/SHA-256, extras detection), package import
   (manifest metadata pre-fill only), full-library backup (VACUUM INTO
   snapshot + stored-name package + restore guide) and restore into an
   empty folder (verify-first, zip-slip guarded) which then becomes the
   configured library via `core/settings.rs`.
4. **LAN + sync:** `lan.rs` — tiny_http server bound
   only while sharing is on, per-session 6-digit PIN with rolling
   lockout, optional 30-minute auto-stop (armed by default, can be
   turned off for the session before starting or while running);
   the embedded single-page phone client;
   the Python §6 browser endpoints (`/api/search`, `/api/subjects`,
   `/api/file/<id>` with Range resume, `/api/upload`) plus the mobile
   sync family (`/api/sync-manifest`, `/api/sync-upload`,
   `/api/sync-meta`) with fill-blanks-only merging in `core/sync.rs`;
   search itself ported to `core/search.rs`. Uploaded bodies are
   staged under the sender's filename and imported rows keep that
   exact name (never the staging temp name).
5. **Content detection:** `core/pdftext.rs` (zero-
   dependency PDF stream/title scanner, FlateDecode via `flate2`) and
   `core/detect.rs` (Python-scored subject/chapter/lesson/kind
   evidence from a bounded text sample: PDF title+streams, Office XML
   parts, plain text). Opt-in via settings; confident text values are
   stored like filename hints, the detected subject only ever reaches
   the review dialog as a confidence-labelled suggestion. Desktop and
   package imports only, like the Python app. The same milestone adds
   the Rust Jalali conversion used to stamp school years.
6. **MCP server:** `src/bin/darspack-mcp.rs` — a
   headless stdio JSON-RPC 2.0 binary (16 tools, same names/shapes as
   the Python server), bundled beside the app through the package's
   second `src/bin` target — the Tauri CLI bundles every bin target
   of the package, so the sidecar needs no extra bundler entry
   (declaring the same file under `bundle.externalBin` as well would
   install it twice and fail MSI packaging).
   `core/mcp_launch.rs` resolves the sidecar path and the configured
   library once and builds the setup prompt and client configs shared
   by the help window and the CLI: `--selftest` prints a
   side-effect-free health report, `--print-config` prints
   ready-to-paste client configs, and `--print-agent-prompt` prints
   the one-prompt setup text. The help window (F1) copies that same
   text with this machine's paths already filled in.
7. **Polish:** statistics + activity-history screens,
   in-app help center (agent setup prompt and shortcuts), local-first
   feedback (`feedback.jsonl` + pending queue, opt-in online POST from
   an async command), keyboard shortcuts (Ctrl+F/O/E, Delete, F1, F5,
   Esc), sortable list, drag-and-drop import, and library relocation
   (copy + SHA-256 verification before switching the configured path).
8. **Visual redesign:** the shell reads as a student's notebook rather
   than a dashboard — a bookmark spine for navigation, a ruled file
   page, ink kind-stamps, a ledger strip for statistics, paper sheets
   for dialogs, and a single Vazirmatn type scale. Motion only answers
   actions; the four colour families remain.
9. **Rounded shell + themed title bar:** one soft radius language
   (pill buttons/chips, boxed inputs, generously rounded sheets and
   cards) replaces the sharp corners; the window runs frameless with
   a custom title bar drawn from the active theme tokens (drag
   region plus minimize/maximize/close, permission-scoped in
   `capabilities/default.json`); a persistent banner mirrors the
   Python app's LAN indicator while sharing is on, with the
   auto-off countdown fed by `LanInfo.expiresAt` when armed; the share dialog
   lays PIN, addresses and QR side by side so it fits without
   scrolling. The MCP sidecar is smoke-tested over real stdio in
   every CI build job (`scripts/mcp_smoke.py`).
