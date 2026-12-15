//! Tauri command handlers — thin wrappers over the core.
//!
//! Each command resolves the configured library (settings override or
//! the platform default folder) and opens it fresh — stateless per
//! call, see `docs/architecture.md`. Argument names arrive camelCase
//! from JavaScript and map to these snake_case parameters. Commands
//! that touch SQLite or disk are `async` and run that work through
//! `run_blocking`, off the UI/main thread and the async runtime
//! threads; cheap metadata reads stay synchronous.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

use crate::core::library::{
    BatchOutcome, FileRow, ImportReport, Library, LibrarySummary, TrashEntry, UpdateMeta,
};
use crate::core::mcp_launch;
use crate::core::package::{self, ExportInfo, VerifyReport};
use crate::core::settings::AppSettings;
use crate::lan::{self, LanInfo, LanShared};

fn config_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path().app_config_dir().map_err(|e| e.to_string())
}

fn lib_for(app: &tauri::AppHandle) -> Result<Library, String> {
    resolve_library_to_open(&config_dir(app)?)
}

/// The configured library for informational reads and for the
/// current-folder side of a switch: never errors over a folder
/// that is currently missing, so a vanished folder can still be
/// replaced from settings.
fn configured_library(app: &tauri::AppHandle) -> Result<Library, String> {
    Ok(Library::configured(&config_dir(app)?))
}

/// The folder explicitly named by the raw settings file, if any.
/// Valid JSON is read field by field; a damaged file falls back to
/// scanning the raw text for the same quoted value, so a torn write
/// cannot quietly drop a named folder.
fn explicit_library_path_from_raw(text: &str) -> Option<String> {
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(text) {
        return match map.get("libraryPath") {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
            _ => None,
        };
    }
    let key = "\"libraryPath\"";
    let rest = &text[text.find(key)? + key.len()..];
    let after = rest[rest.find(':')? + 1..].trim_start();
    let bytes = after.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() {
        match bytes[end] {
            b'\\' => end += 2,
            b'"' => break,
            _ => end += 1,
        }
    }
    if end >= bytes.len() {
        return None;
    }
    let value = serde_json::from_str::<String>(&after[..=end]).ok()?;
    if value.trim().is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Resolve the library a normal open should use. A first run (no
/// settings file, or no explicit folder named in it) resolves to
/// the default folder and the usual create-on-open path follows.
/// A settings file that explicitly names a folder which is no
/// longer there is an error instead: opening the default would
/// silently start an empty library under a familiar name.
/// Resolution itself creates nothing.
fn resolve_library_to_open(config_dir: &Path) -> Result<Library, String> {
    let settings = AppSettings::load(config_dir);
    let effective = settings.effective_library_path();
    if let Ok(text) = std::fs::read_to_string(config_dir.join("settings.json")) {
        if let Some(explicit) = explicit_library_path_from_raw(&text) {
            let explicit_path =
                crate::core::library::absolute_lexical(Path::new(&explicit));
            if !explicit_path.exists() {
                // An existing file at the named path keeps the
                // settings fallback to the default folder; only a
                // folder that has vanished is an error here.
                return Err(format!(
                    "پوشه‌ی کتابخانه‌ی تنظیم‌شده پیدا نشد: {}؛ آن را برگردان یا از تنظیمات، پوشه‌ی دیگری برای کتابخانه انتخاب کن.",
                    explicit_path.display()
                ));
            }
        }
    }
    Ok(Library::new(effective))
}

/// Run blocking library work off the UI thread and flatten the
/// join result into the command error type.
async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Refuse a switch target whose catalog carries a newer schema or
/// lacks expected columns, before settings change. An empty folder
/// has no catalog yet and passes: first open creates its schema.
/// The catalog is checked through a read-only open, so a refused
/// target is left untouched.
fn validate_catalog_for_switch(root: &Path) -> Result<(), String> {
    let catalog = root.join("catalog.db");
    if !catalog.is_file() {
        return Ok(());
    }
    let conn = crate::core::db::open_existing(&catalog)
        .map_err(|e| format!("کاتالوگ این پوشه خوانا نیست: {e}"))?;
    crate::core::db::check_schema_version(&conn)?;
    crate::core::db::validate_expected_columns(&conn)
}

/// One library-location change at a time. A relocation is long, and
/// a second change started during it (double click, a retry) would
/// race the first one's destination checks and settings write.
static LIBRARY_SWITCH_LOCK: Mutex<()> = Mutex::new(());

fn library_switch_guard() -> Result<MutexGuard<'static, ()>, String> {
    match LIBRARY_SWITCH_LOCK.try_lock() {
        Ok(guard) => Ok(guard),
        Err(std::sync::TryLockError::WouldBlock) => {
            Err("تغییر کتابخانه در حال انجام است؛ کمی صبر کن.".to_string())
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
    }
}

/// The LAN server keeps serving the library it was started on, so a
/// location change while it runs would strand phones on the old
/// folder while the app itself moved on. Refuse until sharing stops.
fn ensure_lan_stopped(state: &LanShared) -> Result<(), String> {
    if lan::status(state).running {
        return Err(
            "اشتراک‌گذاری شبکه روشن است؛ پیش از تغییر کتابخانه آن را خاموش کن."
                .to_string(),
        );
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub library_path: String,
    pub platform: String,
}

#[tauri::command]
pub fn app_info(app: tauri::AppHandle) -> AppInfo {
    let library_path = configured_library(&app)
        .map(|lib| lib.root().to_string_lossy().into_owned())
        .unwrap_or_default();
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        library_path,
        platform: std::env::consts::OS.to_string(),
    }
}

/// Everything the help window needs to describe MCP setup for this
/// machine: the resolved server command, ready-to-paste prompt and
/// client configurations. Purely descriptive — nothing is written,
/// started or registered here.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSetupInfo {
    pub available: bool,
    pub note: String,
    pub server_path: String,
    pub library_path: String,
    pub command_line: String,
    pub selftest_line: String,
    pub opencode_add_line: String,
    pub claude_add_line: String,
    pub prompt: String,
    pub mcp_config_json: String,
    pub opencode_config_json: String,
}

#[tauri::command]
pub fn mcp_setup_info(app: tauri::AppHandle) -> Result<McpSetupInfo, String> {
    let lib = lib_for(&app)?;
    let library = lib.root().to_path_buf();
    let launch = mcp_launch::resolve_launch(&library);
    Ok(McpSetupInfo {
        available: launch.available,
        note: launch.note.clone(),
        server_path: launch.command.clone(),
        library_path: library.to_string_lossy().into_owned(),
        command_line: launch.command_line(),
        selftest_line: launch.selftest_line(),
        opencode_add_line: launch.opencode_add_line(),
        claude_add_line: launch.claude_add_line(),
        prompt: mcp_launch::build_agent_prompt(&launch),
        mcp_config_json: mcp_launch::config_json(&mcp_launch::build_mcp_config(&launch)),
        opencode_config_json: mcp_launch::config_json(&mcp_launch::build_opencode_config(&launch)),
    })
}

/// Open (creating if needed) the configured library and return its summary.
#[tauri::command]
pub async fn open_library(app: tauri::AppHandle) -> Result<LibrarySummary, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let conn = lib.connect()?;
        lib.summary(&conn)
    })
    .await
}

#[tauri::command]
pub async fn list_files(app: tauri::AppHandle) -> Result<Vec<FileRow>, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let conn = lib.connect()?;
        lib.list_files(&conn)
    })
    .await
}

/// Executable and script extensions that need an explicit
/// confirmation before the OS viewer is handed the file. Mirrors
/// the blocklist applied to LAN uploads.
const BLOCKED_OPEN_EXTS: &[&str] = &[
    ".exe", ".dll", ".sys", ".drv", ".com", ".scr", ".cpl", ".ocx", ".bat", ".cmd", ".ps1",
    ".psm1", ".psd1", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".hta", ".msi", ".msp",
    ".msm", ".apk", ".appx", ".appxbundle", ".msix", ".msixbundle", ".gadget", ".jar", ".py",
    ".pyw", ".pyc", ".sh", ".bash", ".zsh", ".pl", ".rb", ".php", ".reg", ".inf", ".lnk",
    ".pif", ".application", ".scf", ".sct",
];

/// The blocked extension carried by either name, if any.
/// Trailing dots and spaces are stripped first, matching how the
/// OS resolves the handed-over path.
fn blocked_open_extension(stored_name: &str, original_name: &str) -> Option<String> {
    [stored_name, original_name]
        .iter()
        .find_map(|name| {
            let trimmed = name.trim_end_matches(['.', ' ']).to_lowercase();
            let dot = trimmed.rfind('.')?;
            if dot == 0 {
                return None;
            }
            let ext = &trimmed[dot..];
            BLOCKED_OPEN_EXTS
                .contains(&ext)
                .then(|| ext.to_string())
        })
}

/// Machine-readable refusal returned until the caller confirms.
/// The `code` field is the stable part a frontend can branch on.
fn confirm_open_required_error(extension: &str) -> String {
    serde_json::to_string(&serde_json::json!({
        "code": "confirm_open_required",
        "extension": extension,
    }))
    .unwrap_or_else(|_| "confirm_open_required".to_string())
}

/// Counter making every per-open temp folder unique within the
/// process; the pid and a nanosecond stamp separate processes.
static OPEN_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh temp path for opening one stored file by its plain
/// stored name, inside its own subfolder of the system temp
/// folder. A separate folder per open keeps concurrent opens —
/// and a viewer that is still reading an earlier copy — from
/// ever sharing (and clobbering) one path.
fn temp_open_path(stored_name: &str) -> Result<PathBuf, String> {
    let counter = OPEN_TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir()
        .join("darspack-open")
        .join(format!("{}-{counter}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("ساختن پوشه‌ی موقت برای باز کردن فایل ممکن نشد: {e}"))?;
    Ok(dir.join(stored_name))
}

/// Hand one stored file to the OS default viewer (double-click in the
/// file manager, like the Python app). The row must exist and the
/// stored copy must be on disk; opening is fire-and-forget. A file
/// with an executable or script extension opens only when
/// `confirm_open` is true; until then the call fails with a
/// machine-readable confirmation error and nothing is opened.
///
/// The viewer receives a copy in a per-open temp folder, never the
/// stored file itself: editors write back in place, and saving
/// into the library copy would silently change the master file
/// while the catalog hash and size still describe the old bytes.
#[tauri::command]
pub async fn open_file(
    app: tauri::AppHandle,
    file_id: i64,
    confirm_open: Option<bool>,
) -> Result<(), String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let conn = lib.connect()?;
        // One targeted row lookup instead of listing the whole
        // library to find this file.
        let row = lib
            .file_by_id(&conn, file_id)?
            .ok_or_else(|| "این فایل در کتابخانه پیدا نشد.".to_string())?;
        if !crate::core::library::is_plain_stored_name(&row.stored_name) {
            return Err(format!("نام نامعتبر در کتابخانه: {}", row.stored_name));
        }
        let path = lib.root().join("files").join(&row.stored_name);
        if !path.is_file() {
            return Err("فایل روی دیسک پیدا نشد؛ شاید جابه‌جا شده است.".to_string());
        }
        if let Some(ext) = blocked_open_extension(&row.stored_name, &row.original_name) {
            if !confirm_open.unwrap_or(false) {
                return Err(confirm_open_required_error(&ext));
            }
        }
        let temp_path = temp_open_path(&row.stored_name)?;
        std::fs::copy(&path, &temp_path)
            .map_err(|e| format!("کپی فایل برای باز کردن ممکن نشد: {e}"))?;
        open_with_default_viewer(&temp_path)
    })
    .await
}

fn open_with_default_viewer(path: &std::path::Path) -> Result<(), String> {
    let spawn_error = |e: std::io::Error| format!("باز کردن فایل ممکن نشد: {e}");
    if cfg!(target_os = "windows") {
        // rundll32's FileProtocolHandler opens the path with its
        // registered handler; std quotes the argument, so spaces and
        // '&' in library paths stay literal.
        std::process::Command::new("rundll32")
            .arg("url.dll,FileProtocolHandler")
            .arg(path)
            .spawn()
            .map_err(spawn_error)?;
    } else if cfg!(target_os = "linux") {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(spawn_error)?;
    } else {
        return Err("باز کردن فایل در این سیستم‌عامل پشتیبانی نمی‌شود.".to_string());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn update_file_meta(
    app: tauri::AppHandle,
    file_id: i64,
    subject_name: String,
    chapter: Option<i64>,
    lesson: Option<i64>,
    kind: Option<String>,
    school_year: Option<String>,
    note: String,
    tags: Vec<String>,
) -> Result<FileRow, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.update_meta(
            &mut conn,
            &UpdateMeta {
                file_id,
                subject_name,
                chapter,
                lesson,
                kind,
                school_year,
                note,
                tags,
            },
        )
    })
    .await
}

#[tauri::command]
pub async fn seed_sample_library(app: tauri::AppHandle) -> Result<LibrarySummary, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.seed_sample(&mut conn)?;
        lib.summary(&conn)
    })
    .await
}

#[tauri::command]
pub async fn list_trash(app: tauri::AppHandle) -> Vec<TrashEntry> {
    let lib = match lib_for(&app) {
        Ok(lib) => lib,
        Err(_) => return Vec::new(),
    };
    run_blocking(move || Ok(lib.list_trash()))
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub async fn import_files(
    app: tauri::AppHandle,
    paths: Vec<String>,
    school_year: Option<String>,
) -> Result<ImportReport, String> {
    let lib = lib_for(&app)?;
    let detect = AppSettings::load(&config_dir(&app)?).detect_from_content;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.import_paths(&mut conn, &paths, school_year, detect, false)
    })
    .await
}

#[tauri::command]
pub async fn delete_files(app: tauri::AppHandle, ids: Vec<i64>) -> Result<BatchOutcome, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.delete_files(&mut conn, &ids)
    })
    .await
}

#[tauri::command]
pub async fn restore_trash(
    app: tauri::AppHandle,
    trash_names: Vec<String>,
) -> Result<BatchOutcome, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.restore_trash(&mut conn, &trash_names)
    })
    .await
}

/// Every supplied name must be one plain file name. The core
/// checks again before removing anything; refusing here keeps a
/// crafted name from even opening the catalog.
fn validate_trash_names(names: &[String]) -> Result<(), String> {
    for name in names {
        if !crate::core::library::is_plain_stored_name(name) {
            return Err(format!("نام نامعتبر در زباله: {name}"));
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn purge_trash(
    app: tauri::AppHandle,
    trash_names: Vec<String>,
) -> Result<BatchOutcome, String> {
    validate_trash_names(&trash_names)?;
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.purge_trash(&mut conn, &trash_names)
    })
    .await
}

#[tauri::command]
pub async fn empty_trash(app: tauri::AppHandle) -> Result<BatchOutcome, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        lib.empty_trash(&mut conn)
    })
    .await
}

/// Export a درس‌پک package. An empty `file_ids` exports the whole library.
#[tauri::command]
pub async fn export_package(
    app: tauri::AppHandle,
    dest: String,
    file_ids: Vec<i64>,
) -> Result<ExportInfo, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let conn = lib.connect()?;
        let ids = if file_ids.is_empty() {
            let mut stmt = conn
                .prepare("SELECT id FROM files ORDER BY id")
                .map_err(|e| e.to_string())?;
            let collected = stmt
                .query_map([], |r| r.get::<_, i64>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            collected
        } else {
            file_ids
        };
        package::export_package(
            &conn,
            &lib.root().join("files"),
            &ids,
            std::path::Path::new(&dest),
            false,
            true,
        )
    })
    .await
}

#[tauri::command]
pub async fn verify_package(zip_path: String) -> Result<VerifyReport, String> {
    run_blocking(move || Ok(package::verify_package(std::path::Path::new(&zip_path)))).await
}

#[tauri::command]
pub async fn import_package(
    app: tauri::AppHandle,
    zip_path: String,
) -> Result<ImportReport, String> {
    let lib = lib_for(&app)?;
    let detect = AppSettings::load(&config_dir(&app)?).detect_from_content;
    run_blocking(move || {
        let mut conn = lib.connect()?;
        package::import_package(
            &mut conn,
            &lib.root().join("files"),
            std::path::Path::new(&zip_path),
            detect,
        )
    })
    .await
}

#[tauri::command]
pub async fn export_backup(app: tauri::AppHandle, dest: String) -> Result<ExportInfo, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        // The backup snapshot carries the catalog availability
        // flags, so refresh them explicitly before it is taken;
        // the export hashes every file in any case.
        {
            let conn = lib.connect()?;
            lib.reconcile_available(&conn)?;
        }
        package::backup_library(&lib, std::path::Path::new(&dest))
    })
    .await
}

/// Restore a backup into an empty destination folder, then point the
/// app's configured library at it. The restored folder is opened and
/// summarized BEFORE settings switch to it, so a backup whose catalog
/// cannot be read never becomes the configured library.
#[tauri::command]
pub async fn restore_backup(
    app: tauri::AppHandle,
    state: tauri::State<'_, LanShared>,
    zip_path: String,
    dest: String,
) -> Result<LibrarySummary, String> {
    // The LAN check reads shared state, so it runs here, before the
    // blocking closure; no state value crosses into it. The switch
    // guard is taken inside the closure, with the rest of the
    // switch, mirroring the other location changes.
    ensure_lan_stopped(&state)?;
    let dest_root = crate::core::library::absolute_lexical(Path::new(dest.trim()));
    let dir = config_dir(&app)?;
    run_blocking(move || {
        let _guard = library_switch_guard()?;
        package::restore_backup(Path::new(&zip_path), &dest_root)?;
        let restored = Library::new(dest_root.clone());
        validate_catalog_for_switch(&dest_root)?;
        let summary = {
            let conn = restored.connect()?;
            restored.summary(&conn)?
        };
        let restored_path = dest_root.to_string_lossy().into_owned();
        AppSettings::update(&dir, |settings| {
            settings.library_path = Some(restored_path.clone());
        })?;
        Ok(summary)
    })
    .await
}

#[tauri::command]
pub fn get_library_path(app: tauri::AppHandle) -> Result<String, String> {
    let lib = configured_library(&app)?;
    Ok(lib.root().to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn get_stats(app: tauri::AppHandle) -> Result<crate::core::stats::Stats, String> {
    let lib = lib_for(&app)?;
    run_blocking(move || {
        let conn = lib.connect()?;
        crate::core::stats::library_stats(&conn)
    })
    .await
}

#[tauri::command]
pub async fn get_history(
    app: tauri::AppHandle,
    limit: Option<i64>,
) -> Result<Vec<crate::core::stats::ActivityEntry>, String> {
    let lib = lib_for(&app)?;
    let limit = limit.unwrap_or(200).clamp(1, 2000);
    run_blocking(move || {
        let conn = lib.connect()?;
        crate::core::stats::activity_history(&conn, limit)
    })
    .await
}

#[tauri::command]
pub async fn submit_feedback(
    app: tauri::AppHandle,
    payload: crate::core::feedback::FeedbackPayload,
) -> Result<crate::core::feedback::FeedbackResult, String> {
    let lib = lib_for(&app)?;
    // Log first on a short-lived connection (rusqlite's Connection is
    // not Send, so no reference to it may live across the POST await).
    // The write itself runs on a blocking thread; only owned values
    // (the library root and the category) cross into the closure.
    let root = lib.root().to_path_buf();
    let category = payload.category.clone();
    run_blocking(move || {
        let log_lib = Library::new(root);
        let conn = log_lib.connect()?;
        let _ = crate::core::db::log(&conn, "feedback", &category);
        Ok(())
    })
    .await?;
    let settings = AppSettings::load(&config_dir(&app)?);
    crate::core::feedback::submit_feedback(
        &lib,
        &payload,
        settings.feedback_endpoint,
        settings.feedback_form_url,
    )
    .await
}

#[tauri::command]
pub fn get_feedback_draft(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    Ok(crate::core::feedback::load_draft(lib_for(&app)?.root()))
}

#[tauri::command]
pub fn save_feedback_draft(app: tauri::AppHandle, draft: serde_json::Value) -> Result<(), String> {
    crate::core::feedback::save_draft(lib_for(&app)?.root(), &draft)
}

#[tauri::command]
pub fn clear_feedback_draft(app: tauri::AppHandle) {
    let root = match lib_for(&app) {
        Ok(lib) => lib.root().to_path_buf(),
        Err(_) => return,
    };
    crate::core::feedback::clear_draft(&root);
}

/// The opt-in content-detection setting (off by default).
#[tauri::command]
pub fn get_detect_from_content(app: tauri::AppHandle) -> bool {
    match config_dir(&app) {
        Ok(dir) => AppSettings::load(&dir).detect_from_content,
        Err(_) => false,
    }
}

#[tauri::command]
pub fn set_detect_from_content(app: tauri::AppHandle, value: bool) -> Result<bool, String> {
    let dir = config_dir(&app)?;
    let updated = AppSettings::update(&dir, |settings| {
        settings.detect_from_content = value;
    })?;
    Ok(updated.detect_from_content)
}

/// Start LAN sharing on the configured library (fresh PIN). The
/// 30-minute auto-stop is armed unless `auto_stop` is false.
#[tauri::command]
pub fn lan_start(
    app: tauri::AppHandle,
    state: tauri::State<'_, LanShared>,
    auto_stop: Option<bool>,
) -> Result<LanInfo, String> {
    let lib = lib_for(&app)?;
    lan::start(&state, lib.root().to_path_buf(), auto_stop.unwrap_or(true))
}

/// Arm or disarm the 30-minute auto-stop of the running session.
#[tauri::command]
pub fn lan_set_auto_stop(state: tauri::State<'_, LanShared>, auto_stop: bool) -> LanInfo {
    lan::set_auto_stop(&state, auto_stop)
}

#[tauri::command]
pub fn lan_stop(state: tauri::State<'_, LanShared>) -> LanInfo {
    lan::stop(&state)
}

#[tauri::command]
pub fn lan_status(state: tauri::State<'_, LanShared>) -> LanInfo {
    lan::status(&state)
}

/// Copy the current library to a new folder, verify the copy end to
/// end, then switch the configured library. Nothing is deleted from
/// the old folder — the user removes it when happy. The heavy lifting
/// (destination checks, snapshot, hashing, cleanup on failure) lives
/// in the core so it runs under unit tests.
#[tauri::command]
pub async fn relocate_library(
    app: tauri::AppHandle,
    state: tauri::State<'_, LanShared>,
    dest: String,
) -> Result<String, String> {
    ensure_lan_stopped(&state)?;
    let dest = dest.trim().to_string();
    if dest.is_empty() {
        return Err("پوشه‌ی مقصد خالی است".to_string());
    }
    let lib = lib_for(&app)?;
    let dir = config_dir(&app)?;
    run_blocking(move || {
        let _guard = library_switch_guard()?;
        let new_root = crate::core::library::relocate_to(&lib, Path::new(&dest))?;
        let new_root_text = new_root.to_string_lossy().into_owned();
        AppSettings::update(&dir, |settings| {
            settings.library_path = Some(new_root_text.clone());
        })?;
        Ok(new_root_text)
    })
    .await
}

/// Open another folder as the library (no copying): an existing
/// library folder opens as-is, an empty folder becomes a new library.
/// Passing null (or an empty string) clears the override and returns
/// to the platform default folder. The target is validated before
/// settings change, so a bad path can never brick the next launch.
#[tauri::command]
pub async fn set_library_path(
    app: tauri::AppHandle,
    state: tauri::State<'_, LanShared>,
    path: Option<String>,
) -> Result<String, String> {
    ensure_lan_stopped(&state)?;
    let dir = config_dir(&app)?;
    run_blocking(move || {
        let _guard = library_switch_guard()?;
        // The target is fully validated before the update below;
        // the closure itself only assigns the validated value. The
        // current folder comes from the informational resolution,
        // so replacing a vanished folder works here even though
        // opening it fails with a clear error.
        let validated_path: Option<String> = match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let current = Library::configured(&dir).root().to_path_buf();
                let validated = crate::core::library::validate_switch_target(
                    &current,
                    Path::new(p.trim()),
                )?;
                validate_catalog_for_switch(&validated)?;
                Some(validated.to_string_lossy().into_owned())
            }
            None => None,
        };
        let updated = AppSettings::update(&dir, |settings| {
            settings.library_path = validated_path;
        })?;
        Ok(updated
            .effective_library_path()
            .to_string_lossy()
            .into_owned())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "darspack-commandstest-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_settings(dir: &Path, text: &str) {
        std::fs::write(dir.join("settings.json"), text).unwrap();
    }

    fn default_root() -> PathBuf {
        crate::core::library::default_library_path()
    }

    #[test]
    fn first_run_without_settings_file_resolves_to_default() {
        let dir = temp_config_dir("firstrun");
        let lib = resolve_library_to_open(&dir).unwrap();
        assert_eq!(lib.root(), default_root().as_path());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_without_explicit_folder_resolve_to_default() {
        let dir = temp_config_dir("noexplicit");
        write_settings(&dir, "{\"libraryPath\": null}");
        let lib = resolve_library_to_open(&dir).unwrap();
        assert_eq!(lib.root(), default_root().as_path());
        write_settings(&dir, "{\"libraryPath\": \"  \"}");
        let lib = resolve_library_to_open(&dir).unwrap();
        assert_eq!(lib.root(), default_root().as_path());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vanished_explicit_folder_is_an_error_and_creates_nothing() {
        let dir = temp_config_dir("vanished");
        let missing = dir.join("gone-library");
        let text = serde_json::json!({"libraryPath": missing.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let err = resolve_library_to_open(&dir)
            .map(|lib| lib.root().to_path_buf())
            .unwrap_err();
        let missing_text = missing.to_string_lossy().into_owned();
        assert!(
            err.contains(missing_text.as_str()),
            "error names the missing folder: {err}"
        );
        assert!(!missing.exists(), "resolution creates nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vanished_explicit_folder_is_found_in_damaged_settings() {
        let dir = temp_config_dir("vanisheddamaged");
        let missing = dir.join("gone-library");
        let quoted = serde_json::to_string(&missing.to_string_lossy().into_owned()).unwrap();
        write_settings(&dir, &format!("{{\"libraryPath\": {quoted},"));
        let err = resolve_library_to_open(&dir)
            .map(|lib| lib.root().to_path_buf())
            .unwrap_err();
        assert!(
            err.contains("پیدا نشد"),
            "damaged settings still produce the clear error: {err}"
        );
        assert!(!missing.exists(), "resolution creates nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_explicit_folder_resolves_to_itself() {
        let dir = temp_config_dir("existingexplicit");
        let library_dir = dir.join("my-library");
        std::fs::create_dir_all(&library_dir).unwrap();
        let text =
            serde_json::json!({"libraryPath": library_dir.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let lib = resolve_library_to_open(&dir).unwrap();
        assert_eq!(
            lib.root(),
            crate::core::library::absolute_lexical(&library_dir).as_path()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocked_open_extension_covers_stored_and_original_names() {
        assert_eq!(
            blocked_open_extension("000001.exe", "درس.pdf").as_deref(),
            Some(".exe")
        );
        assert_eq!(
            blocked_open_extension("000001.pdf", "installer.EXE").as_deref(),
            Some(".exe")
        );
        assert_eq!(
            blocked_open_extension("000001.bat", "نکته.txt").as_deref(),
            Some(".bat")
        );
        assert_eq!(blocked_open_extension("000001.pdf", "درس.pdf"), None);
        assert_eq!(blocked_open_extension("000001", "بدون پسوند"), None);
        // Trailing dot/space spellings resolve to the same extension
        // on disk, so they are treated the same here.
        assert_eq!(
            blocked_open_extension("000001.exe.", "x.pdf").as_deref(),
            Some(".exe")
        );
        assert_eq!(
            blocked_open_extension("000001.PS1 ", "x.pdf").as_deref(),
            Some(".ps1")
        );
    }

    #[test]
    fn confirm_error_is_machine_readable() {
        let text = confirm_open_required_error(".exe");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["code"], "confirm_open_required");
        assert_eq!(value["extension"], ".exe");
    }

    #[test]
    fn temp_open_paths_are_unique_and_keep_the_stored_name() {
        let first = temp_open_path("000001.pdf").unwrap();
        let second = temp_open_path("000001.pdf").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.file_name().and_then(|n| n.to_str()), Some("000001.pdf"));
        assert_eq!(second.file_name().and_then(|n| n.to_str()), Some("000001.pdf"));
        assert!(first.parent().unwrap().is_dir());
        assert!(second.parent().unwrap().is_dir());
        let _ = std::fs::remove_dir_all(first.parent().unwrap());
        let _ = std::fs::remove_dir_all(second.parent().unwrap());
    }

    #[test]
    fn trash_name_validation_refuses_anything_but_plain_names() {
        assert!(validate_trash_names(&["000001.pdf".to_string()]).is_ok());
        assert!(validate_trash_names(&[]).is_ok());
        assert!(validate_trash_names(&["../catalog.db".to_string()]).is_err());
        assert!(validate_trash_names(&["a/b.txt".to_string()]).is_err());
        assert!(validate_trash_names(&["a\\b.txt".to_string()]).is_err());
        assert!(validate_trash_names(&["".to_string()]).is_err());
    }
}
