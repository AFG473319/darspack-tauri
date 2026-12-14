# CI & releases

All installs, checks and builds run in GitHub Actions: it installs the
Rust and Node toolchains and the dependencies, runs every check, and
builds the Windows and Linux bundles.

## Workflows

- **`ci.yml`** — on every push and pull request.
  - `check` (Ubuntu): `npm install`, frontend tests (`vitest`), lint
    (`eslint`), strict typecheck (`tsc --noEmit`), frontend production
    build, then `cargo test` in
    `src-tauri/` (runs after the frontend build so `dist/` exists for the
    Tauri build script), then `scripts/check_release_tag.py` in
    consistency mode (no tag): `tauri.conf.json` and `Cargo.toml` versions
    must agree.
  - `build-windows` (Windows): `tauri build` with NSIS + MSI bundles, plus
    a portable zip (`DarsPack-windows.zip` containing `DarsPack.exe`).
    Uploaded as one workflow artifact. The bundle product name is
    «DarsPack Tauri» (distinct from the Python app's «DarsPack»), so the
    installers' Start Menu/desktop shortcuts and uninstall entries never
    replace the Python app's; staged installer files are renamed to
    `DarsPackTauri-Setup.exe` / `DarsPackTauri-x64.msi`.
  - `build-linux` (Ubuntu): `tauri build` with deb + AppImage bundles,
    plus a portable tarball (`DarsPack-linux.tar.gz` containing the
    binary). Uploaded as one workflow artifact.
  - `UI screenshots` (Ubuntu): on pull requests and on pushes to `main`
    only. Builds the frontend, then `scripts/screenshots/run.js` drives
    it in the runner's Chrome through scripted preview scenes
    (`/?preview=<id>`, see `src/lib/preview-scenes.ts`) and captures
    every interface state across colour families, light/dark, both
    languages and window sizes. Uploads the `screenshots` artifact (a
    gallery `index.html` plus `manifest.json`), writes the run summary
    on the run page, and keeps one comment on the pull request pointing
    at the latest run. Fails when a scenario cannot reach its state or
    a page writes an error to the console.
  - Build artifacts are retained 30 days.
- **`release.yml`** — on `v*.*.*` tag push (publishes) or manual dispatch
  with `dry_run` (default true: builds everything, uploads artifacts,
  publishes nothing — the rehearsal path).
  Same builds as CI, plus `SHA256SUMS.txt` over the assets, then a GitHub
  Release via generated notes. A release is done when the run is green and
  `gh release view <tag> --json assets` lists every expected asset —
  assets are never downloaded back to verify checksums (checksums are
  computed on the runner before upload).

## Versions and tags

- Stable: `vX.Y.Z` → «DarsPack X.Y.Z», GitHub Latest.
- Beta: `vX.Y.Z-beta.N` (also `-alpha.N` / `-rc.N`) → Pre-release, never
  Latest. The in-app version carries the full suffix so testers can read
  the exact build; stable uses the plain number.
- Version sources: `src-tauri/tauri.conf.json` → `version` and
  `src-tauri/Cargo.toml` → `package.version`. Both must match the tag;
  `scripts/check_release_tag.py` enforces it (with a tag argument:
  `python3 scripts/check_release_tag.py v0.1.0`).
- **Never move or re-point a published tag.** A bad release is fixed with
  a new version and tag.
- A release always starts with a deliberate version bump and a tag; no
  workflow cuts one on its own.
- Release notes are GitHub's generated changelog (`## What's Changed`, one
  bullet per merged PR since the previous tag, `Full Changelog` line
  last) — which is why PR titles are written as changelog entries:
  imperative, scoped (`feat(ui): …`).

## Notes for future maintainers

- The MCP sidecar (`darspack-mcp`) is a second binary target in the
  same Cargo package (`default-run` names the main binary). The
  Tauri CLI bundles every bin target of the package beside the main
  app, so the sidecar ships in the installers with no extra bundler
  configuration — declaring it under `bundle.externalBin` too would
  install the same file twice and fail MSI packaging. Build jobs
  pre-build it with `cargo build --release --bin darspack-mcp` for
  the smoke test.
- No lockfiles are committed yet, so CI uses `npm install`. Committing
  `package-lock.json` + `Cargo.lock` and switching to frozen installs is a
  planned hardening step.
- `cargo fmt --check` and `cargo clippy` run would be welcome gates once
  the codebase stabilises; they are not gating yet.
