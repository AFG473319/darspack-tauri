<div align="center">

# درس‌پک | DarsPack (Tauri)

**All your school files in one place where you can find them. Offline, Persian-first, no account needed.**

همه‌ی فایل‌های درسی (جزوه، نمونه‌سوال، کاربرگ) در یک جای مرتب و قابل جستو‌جو — آفلاین، فارسی و بدون حساب کاربری.

</div>

DarsPack is a desktop app for Windows and Linux, made for Iranian middle-school use. It organises class notes (جزوه), sample exams (نمونه‌سوال) and worksheets (کاربرگ) by subject, chapter and kind in a library the app itself manages. This repository is the Tauri rewrite (Rust core + React frontend); it reads the exact same library format as the original Python app, so existing libraries open unchanged. A new reader does not need that background: install the app, create or open a library folder, import files, confirm each file's subject, chapter and kind in the review step, then find files again with search and filters.

> **Status:** import, packages, and phone sync over the local network are shipped — native file/folder pickers, copy-in with duplicate detection, classification review, trash with restore, package export/verify/import and backup/restore, LAN sharing with a phone page and sync endpoints, opt-in content detection, and the `darspack-mcp` sidecar — over a real catalog core that shares the original app's library format (in its own separate folder by default). See [`docs/limitations.md`](docs/limitations.md) for the honest list.

## Highlights

- **Organised by you:** after every import a review step confirms each file's subject, chapter and kind — suggestions are pre-filled, never applied silently.
- **Persian-aware search:** «فصل ۳» finds the same files as «فصل 3», Arabic ي / ك match Persian ی / ک, and half-spaces (ZWNJ) are handled correctly.
- **Flagged, never deleted:** exact duplicates and same-name different-content pairs are marked for you to decide. Deletions wait in an in-app trash.
- **Offline-first:** no account, no telemetry, no network by default.

## Screenshots

The library, with search and subject/kind filters:

![The DarsPack library: Persian interface with search, filters and the file list](assets/screenshots/library.png)

| The detail inspector for one file | New files waiting to be classified after import |
|---|---|
| ![File details: subject, chapter, kind, note and tags for the selected file](assets/screenshots/detail.png) | ![Import review: new files with suggested subjects, a duplicate and an unreadable file](assets/screenshots/import-review.png) |
| Trash, with restore and permanent delete | Settings: colour family, light/dark mode, font size and language |
| ![Trash list with restore buttons](assets/screenshots/trash.png) | ![Settings screen with appearance choices](assets/screenshots/settings.png) |

## Development

CI is the source of truth for checks — every push and pull request is verified automatically. CI installs the Rust and Node toolchains and runs the frontend tests and lint, `cargo test`, the version-consistency check, and full Windows and Linux builds whose installers are uploaded as workflow artifacts.

## Documentation

| Document | Contents |
|---|---|
| [`docs/architecture.md`](docs/architecture.md) | Module map and how the Tauri app fits together |
| [`docs/dependencies.md`](docs/dependencies.md) | Every dependency: what, why, licence, size |
| [`docs/limitations.md`](docs/limitations.md) | Known limitations and what's not built yet |
| [`docs/ci.md`](docs/ci.md) | CI jobs and the tag-based release process |
| [`docs/mcp.md`](docs/mcp.md) | Setting up the MCP server |

## License

DarsPack is released under the [GNU General Public License v3.0 or later](LICENSE) — matching the original app. Bundled assets keep their own licences: the Vazirmatn font (SIL Open Font License 1.1, see `src/assets/fonts/OFL.txt`) and the Lucide icons (ISC, see `src/assets/icons/LICENSE`).
