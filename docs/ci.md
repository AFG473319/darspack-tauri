# CI & releases

All installs, checks and builds run in GitHub Actions: it installs the
Rust and Node toolchains and the dependencies, runs every check, and
builds the Windows and Linux bundles.

## Workflows

Both workflows run one active run per ref: a newer event for the same
ref cancels the run it supersedes (`concurrency` with
`cancel-in-progress: true`). Node dependencies are cached by
`setup-node` keyed on `package-lock.json`; the Cargo registry, the
Cargo git cache and `src-tauri/target` are cached with a key made of
the runner OS and the `Cargo.lock` content hash, with a restore key
per OS.

- **`ci.yml`** — on every branch push and on every pull request. Tag
  pushes do not run this workflow; `release.yml` covers tags. Every
  checkout runs with `persist-credentials: false`. Pull requests run
  every job, so required checks always report.
  - `check` (Ubuntu): first `scripts/check_release_tag.py` in
    consistency mode (no tag): `tauri.conf.json`, `Cargo.toml`, and
    `package.json` versions must agree, followed by the unit tests
    for that checker (`scripts/test_check_release_tag.py`). Then a
    frozen frontend install (`npm ci`), a non-blocking
    `npm audit --audit-level=high` report, frontend tests
    (`vitest`), lint (`eslint`), strict typecheck (`tsc --noEmit`),
    frontend production build, then `cargo test --locked` in
    `src-tauri/` (runs after the frontend build so `dist/` exists for
    the Tauri build script), a blocking `cargo fmt --check`, a
    blocking `cargo clippy --all-targets --locked -- -D warnings`,
    and a debug build of the `darspack-mcp` sidecar smoke-tested over
    stdio (`scripts/mcp_smoke.py`).
  - `build-windows` (Windows): builds the frontend, runs
    `cargo test --locked --all-targets` so the Windows code paths are
    tested on a Windows runner, pre-builds the release
    `darspack-mcp` sidecar and smoke-tests it, then `tauri build`
    with NSIS + MSI bundles (`--bundles nsis,msi`, with `--locked`
    passed through to Cargo), plus a portable zip
    (`DarsPack-windows.zip` containing `DarsPack.exe` and
    `darspack-mcp.exe`) and a per-job `SHA256SUMS.txt`. Uploaded as
    one workflow artifact (`darspack-windows`). The bundle product
    name is «DarsPack Tauri» (distinct from the Python app's
    «DarsPack»), so the installers' Start Menu/desktop shortcuts and
    uninstall entries never replace the Python app's; staged
    installer files are renamed to `DarsPackTauri-Setup.exe` /
    `DarsPackTauri-x64.msi` (staging requires exactly one bundle file
    of each kind and fails otherwise).
  - `build-linux` (Ubuntu): pre-builds the release `darspack-mcp`
    sidecar and smoke-tests it, then `tauri build` with deb + AppImage
    bundles (`--bundles deb,appimage`, with `--locked` passed
    through to Cargo), plus a portable tarball
    (`DarsPack-linux.tar.gz` containing `DarsPack` and
    `darspack-mcp`) and a per-job `SHA256SUMS.txt`. Staging selects
    exactly one bundle file of each kind (the step fails otherwise)
    and stages it under a fixed name (`DarsPackTauri-amd64.deb`,
    `DarsPackTauri-x86_64.AppImage`). Uploaded as one workflow
    artifact (`darspack-linux`).
  - `UI screenshots` (Ubuntu): on pull requests and on pushes to
    `main` only, in two jobs. The capture job holds only
    `contents: read`; it builds the frontend, then
    `scripts/screenshots/run.js` drives it in the runner's Chrome
    through scripted preview scenes (`/?preview=<id>`, see
    `src/lib/preview-scenes.ts`) and captures every interface state
    across colour families, light/dark, both languages and window
    sizes. It uploads the `screenshots` artifact (a gallery
    `index.html` plus `manifest.json`, including `summary.md`) and
    writes the run summary on the run page. The comment job needs
    the capture job, holds `pull-requests: write` as its only write
    permission, checks out the base branch (never the pull request
    head), downloads the artifact, and posts the summary with
    `scripts/screenshots/comment.js`, keeping one comment on the
    pull request pointing at the latest run. On pull requests from a
    fork the comment step is skipped and the job still succeeds.
    Capture fails when a scenario cannot reach its state or a page
    writes an error to the console.
  - Build artifacts are retained 30 days.
- **`release.yml`** — on `v*.*.*` tag push (publishes) or manual
  dispatch with `dry_run` (default true: builds everything, uploads
  artifacts, publishes nothing — the rehearsal path). Publishing is
  limited to tag refs: a dispatch with `dry_run` set to false
  publishes only from a tag ref, and a dispatch from a branch never
  publishes. The workflow's top-level permission is `contents: read`;
  only the `publish` job gets `contents: write`. The `check` job
  runs the same checks as CI and, for a tag run, checks the tag
  against the version files before anything else. The Windows and
  Linux build jobs stage the same assets as CI (the release build
  jobs do not write per-job checksum files). The `publish` job
  re-checks that the ref is a tag ref, re-runs the version-against-tag
  check, and fails when a release for the tag already exists; then it
  downloads both artifacts, writes one combined `SHA256SUMS.txt` over
  the exact staged asset names, and publishes a GitHub Release for
  the tag via generated notes, attaching exactly
  `DarsPackTauri-Setup.exe`, `DarsPackTauri-x64.msi`,
  `DarsPack-windows.zip`, `DarsPackTauri-amd64.deb`,
  `DarsPackTauri-x86_64.AppImage`, `DarsPack-linux.tar.gz`, and
  `SHA256SUMS.txt`, marked as a pre-release when the tag carries a
  `-alpha.N`, `-beta.N`, or `-rc.N` suffix. A release is done when
  the run is green and
  `gh release view <tag> --json assets` lists every expected asset —
  assets are never downloaded back to verify checksums (checksums are
  computed on the runner before upload).

## Versions and tags

- Stable: `vX.Y.Z` → «DarsPack X.Y.Z», GitHub Latest.
- Beta: `vX.Y.Z-beta.N` (also `-alpha.N` / `-rc.N`) → Pre-release,
  never Latest. The version files hold the plain base `X.Y.Z` (no
  suffix); the publish job sets `prerelease` for these tags, and the
  tag check accepts the suffix against that base.
- Version sources: `src-tauri/tauri.conf.json` → `version`,
  `src-tauri/Cargo.toml` → `package.version`, and `package.json` →
  `version`. All three must agree, and must match the tag (or, for a
  suffixed tag, its base `X.Y.Z`); `scripts/check_release_tag.py`
  enforces it (with a tag argument:
  `python3 scripts/check_release_tag.py v0.1.0`, or
  `python3 scripts/check_release_tag.py v0.1.0-beta.1` when the files
  hold `0.1.0`). Its unit tests live in
  `scripts/test_check_release_tag.py` and run in the check jobs.
- **Never move or re-point a published tag.** A bad release is fixed
  with a new version and tag.
- A release always starts with a deliberate version bump and a tag;
  no workflow cuts one on its own.
- Release notes are GitHub's generated changelog (`## What's Changed`,
  one bullet per merged PR since the previous tag, `Full Changelog`
  line last) — which is why PR titles are written as changelog
  entries: imperative, scoped (`feat(ui): …`).

## Notes for future maintainers

- The MCP sidecar (`darspack-mcp`) is a second binary target in the
  same Cargo package (`default-run` names the main binary). The
  Tauri CLI bundles every bin target of the package beside the main
  app, so the sidecar ships in the installers with no extra bundler
  configuration — declaring it under `bundle.externalBin` too would
  install the same file twice and fail MSI packaging. The `check`
  job builds the debug sidecar for its smoke test; the Windows and
  Linux build jobs pre-build it with
  `cargo build --locked --release --bin darspack-mcp` and smoke-test
  that release binary before bundling.
- Installs are frozen everywhere: `npm ci` for the frontend and
  `cargo --locked` for every direct Cargo step, including the Tauri
  bundler steps, which pass `--locked` through to Cargo after a `--`
  separator (`tauri build --bundles … -- --locked`). Both lockfiles
  (`package-lock.json`, `src-tauri/Cargo.lock`) are required inputs.
- `bundle.targets` in `src-tauri/tauri.conf.json` lists `nsis`,
  `msi`, `deb`, and `appimage` — the bundles CI builds — so a build
  outside CI produces the same bundle kinds.
- `cargo fmt --check` and `cargo clippy --all-targets --locked --
  -D warnings` block the check jobs. `npm audit --audit-level=high`
  runs as a non-blocking report in the check jobs.
- Dependabot (`.github/dependabot.yml`) checks npm, Cargo
  (`src-tauri`), and GitHub Actions weekly, grouping minor and patch
  updates per ecosystem.
