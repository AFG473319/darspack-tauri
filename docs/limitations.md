# Known limitations

Honest list, updated whenever a real flaw is found.

## Milestone 1 (shell + skeleton) — not yet implemented

- **Import is not wired yet.** Files enter the library only through the
  built-in sample seeding. Native pickers, copy-in + hash on import, and
  the classification review dialog arrive in milestone 2.
- **No trash restore/empty yet.** The trash screen lists sidecars from
  `files/.trash_meta/`; restoring and purging are milestone 2.
- **No packages, backup, LAN sync, content detection, or MCP server
  yet** (milestones 3–4, in that order).
- **No library relocation UI.** The catalog always opens at the default
  path (`~/Documents/DarsPackLibrary`, Linux XDG rules).
- **Frontend preferences** (theme family/mode, language, font size) live
  in webview `localStorage`, not in the catalog's `settings.json` yet.
- **No lockfiles committed.** CI installs with `npm install` (floating
  versions within the recorded ranges) until `package-lock.json` and
  `Cargo.lock` are committed and CI switches to frozen installs.
- **`cargo fmt` / `clippy` are not gates yet.**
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
