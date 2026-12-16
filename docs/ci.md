# CI & releases

All installs, checks and builds run in GitHub Actions: it installs the
Rust and Node toolchains and the dependencies, runs every check, and
builds the Windows and Linux bundles.

## Workflows

- **`ci.yml`** — on every push and pull request. Every checkout runs
  with `persist-credentials: false`.
  - `check` (Ubuntu): frontend install (`npm ci` when
    `package-lock.json` is present, `npm install` until then),
    frontend tests (`vitest`), lint (`eslint`), strict typecheck
    (`tsc --noEmit`), frontend production build, then `cargo test` in
    `src-tauri/` (`--locked` when `Cargo.lock` is present; runs after
    the frontend build so `dist/` exists for the Tauri build script),
    a non-blocking `cargo fmt --check` report, `cargo clippy` without
    `-D warnings`, then a debug build of the `darspack-mcp` sidecar
    smoke-tested over stdio (`scripts/mcp_smoke.py`), then
    `scripts/check_release_tag.py` in consistency mode (no tag):
    `tauri.conf.json`, `Cargo.toml`, and `package.json` versions must
    agree.
  - `build-windows` (Windows): pre-builds the release `darspack-mcp`
    sidecar and smoke-tests it, then `tauri build` with NSIS + MSI
    bundles, plus a portable zip (`DarsPack-windows.zip` containing
    `DarsPack.exe` and `darspack-mcp.exe`) and a per-job
    `SHA256SUMS.txt`. Uploaded as one workflow artifact
    (`darspack-windows`). The bundle product name is
    «DarsPack Tauri» (distinct from the Python app's «DarsPack»), so the
    installers' Start Menu/desktop shortcuts and uninstall entries never
    replace the Python app's; staged installer files are renamed to
    `DarsPackTauri-Setup.exe` / `DarsPackTauri-x64.msi` (staging
    requires exactly one bundle file of each kind and fails
    otherwise).
  - `build-linux` (Ubuntu): pre-builds the release `darspack-mcp`
    sidecar and smoke-tests it, then `tauri build` with deb + AppImage
    bundles, plus a portable tarball (`DarsPack-linux.tar.gz`
    containing `DarsPack` and `darspack-mcp`) and a per-job
    `SHA256SUMS.txt`. Staging selects exactly one bundle file of each
    kind (the step fails otherwise) and stages it under a fixed name
    (`DarsPackTauri-amd64.deb`, `DarsPackTauri-x86_64.AppImage`).
    Uploaded as one workflow artifact (`darspack-linux`).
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
  publishes nothing — the rehearsal path). The workflow's top-level
  permission is `contents: read`; only the `publish` job gets
  `contents: write`. The `check` job runs the same checks as CI and,
  for a tag run, `scripts/check_release_tag.py <tag>`. The Windows and
  Linux build jobs stage the same assets as CI (the release build jobs
  do not write per-job checksum files). The `publish` job — tag runs,
  or a manual dispatch with `dry_run` set to false — downloads both
  artifacts, writes one combined `SHA256SUMS.txt` over the exact
  staged asset names, and publishes a GitHub Release for the run's
  ref via generated notes, marked as a pre-release when the ref
  carries a `-alpha.N`, `-beta.N`, or `-rc.N` suffix. A release is done when the
  run is green and
  `gh release view <tag> --json assets` lists every expected asset —
  assets are never downloaded back to verify checksums (checksums are
  computed on the runner before upload).

## Versions and tags

- Stable: `vX.Y.Z` → «DarsPack X.Y.Z», GitHub Latest.
- Beta: `vX.Y.Z-beta.N` (also `-alpha.N` / `-rc.N`) → Pre-release, never
  Latest. The version files hold the plain base `X.Y.Z` (no suffix);
  the publish job sets `prerelease` for these tags, and the tag check
  accepts the suffix against that base.
- Version sources: `src-tauri/tauri.conf.json` → `version`,
  `src-tauri/Cargo.toml` → `package.version`, and `package.json` →
  `version`. All three must agree, and must match the tag (or, for a
  suffixed tag, its base `X.Y.Z`); `scripts/check_release_tag.py`
  enforces it (with a tag argument:
  `python3 scripts/check_release_tag.py v0.1.0`, or
  `python3 scripts/check_release_tag.py v0.1.0-beta.1` when the files
  hold `0.1.0`).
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
  install the same file twice and fail MSI packaging. The `check`
  job builds the debug sidecar for its smoke test; the Windows and
  Linux build jobs pre-build it with
  `cargo build --release --bin darspack-mcp` and smoke-test that
  release binary before bundling.
- No lockfiles are committed yet. Both workflows already prefer the
  frozen forms when the files appear (`npm ci`, `cargo --locked` on
  the direct cargo steps) and fall back to range resolution until
  then; the Tauri bundler steps resolve Cargo dependencies
  themselves. Committing `package-lock.json` + `Cargo.lock` turns the
  frozen path on with no workflow change.
- `cargo fmt --check` runs as a non-blocking report and
  `cargo clippy` without `-D warnings` in the check jobs; neither
  gates yet. There is no dependency-audit step: no pinned audit tool
  is wired up, and a floating tool install in CI would defeat the
  frozen-install setup above.
