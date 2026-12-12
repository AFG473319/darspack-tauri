# Dependencies

Every dependency this project uses — what it is, why, its licence, and its
size. An entry is written **before** the dependency is added. Sizes say
«measured in CI» until a CI build has measured them; never guess a number.

Strategy, inherited from DarsPack: prefer the standard library and
zero-dependency code; question every addition's size. Everything below is
installed in CI.

## Rust crates (`src-tauri/Cargo.toml`)

| Crate | Why | Licence | Size |
|---|---|---|---|
| `tauri` 2.x | The app framework: window, webview, commands, bundling | MIT / Apache-2.0 | measured in CI |
| `tauri-build` 2.x | Build script generating the Tauri context | MIT / Apache-2.0 | measured in CI |
| `serde` (derive) | (De)serialise command payloads and trash sidecars | MIT / Apache-2.0 | measured in CI |
| `serde_json` | JSON for the درس‌پک package manifest and sidecars | MIT / Apache-2.0 | measured in CI |
| `rusqlite` + `bundled` | SQLite catalog, byte-compatible with the Python app's `catalog.db`; `bundled` compiles SQLite from source so the build needs no system library | MIT | measured in CI |
| `chrono` | ISO timestamps for `imported_at` / activity log | MIT / Apache-2.0 | measured in CI |
| `sha2` | SHA-256 content hashing — the dedup key, same as the Python app | MIT / Apache-2.0 | measured in CI |
| `tauri-plugin-dialog` 2.x | Native open-file/open-folder pickers for import (milestone 2) | MIT / Apache-2.0 | measured in CI |
| `zip` 2.x | درس‌پک package export/verify/import and full-library backup ZIPs (milestone 3); format-compatible with the Python app's `zipfile` archives | MIT | measured in CI |
| `tiny_http` 0.12 | The opt-in LAN HTTP server (phone browser client + mobile sync endpoints, milestone 4) | MIT / Apache-2.0 | measured in CI |
| `qrcode` 0.14 | QR code in the LAN share window (phone address, no PIN inside) | MIT / Apache-2.0 | measured in CI |
| `flate2` 1.x | Inflating PDF content streams for the zero-dependency text scanner (content detection, milestone 5) | MIT / Apache-2.0 | measured in CI |
| `reqwest` 0.12 | Optional online feedback POST, only from an async command with an 8-second timeout (polish milestone) | MIT / Apache-2.0 | measured in CI |
| `tokio` 1.x (`macros`, `rt`) | Runtime for the async feedback command (Tauri's own async runtime) | MIT | measured in CI |

## npm packages (`package.json`, installed in CI only)

| Package | Why | Licence | Size |
|---|---|---|---|
| `react`, `react-dom` | The frontend UI | MIT | measured in CI |
| `motion` (Motion for React) | Component/page animation: springs, layout transitions, staggered entrances — the «alive» feel | MIT | measured in CI |
| `@tauri-apps/api` | Frontend ↔ Rust command bridge | MIT / Apache-2.0 | measured in CI |
| `@tauri-apps/plugin-dialog` | Native open-file/open-folder pickers for import (milestone 2) | MIT / Apache-2.0 | measured in CI |
| `@tauri-apps/cli` (dev) | `tauri build` / `tauri dev` in CI | MIT / Apache-2.0 | measured in CI |
| `vite` + `@vitejs/plugin-react` (dev) | Frontend dev server and production build | MIT | measured in CI |
| `vitest` (dev) | Frontend unit tests (normalize/format ports) | MIT | measured in CI |
| `eslint` + `@eslint/js` + `eslint-plugin-react-hooks` + `globals` (dev) | Lint gate in CI | MIT | measured in CI |
| `typescript` (dev) | Strict typechecking for the frontend (`tsc --noEmit` gate in CI) | Apache-2.0 | measured in CI |
| `@types/react` + `@types/react-dom` (dev) | React 19 type definitions | MIT | measured in CI |
| `@types/node` (dev) | Node types for `vite.config.ts` | MIT | measured in CI |
| `typescript-eslint` (dev) | TypeScript-aware linting of `.ts`/`.tsx` files | MIT | measured in CI |

## Bundled assets (files in this repo, not packages)

| Asset | Why | Licence |
|---|---|---|
| Vazirmatn font (`src/assets/fonts/`, 4 weights) | Persian-first UI typeface — same font as the Python app and the mobile app | SIL OFL 1.1 (see `OFL.txt` beside the fonts) |
| Lucide icons (`src/assets/icons/*.svg`) | UI icons, same set as the Python app | ISC (see `LICENSE` beside the icons) |
| App icons (`src-tauri/icons/`) | Windows/Linux bundle icons | Project's own mark, from the DarsPack repo |

Copied from the DarsPack repository.

## Planned (not yet added — entry first when their milestone comes)

| Package | Why | Licence |
|---|---|---|
