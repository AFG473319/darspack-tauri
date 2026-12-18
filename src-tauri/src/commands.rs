//! Tauri command handlers — thin wrappers over the core.
//!
//! Each command resolves the configured library (settings override or
//! the platform default folder) and opens it fresh — stateless per
//! call, see `docs/architecture.md`. Argument names arrive camelCase
//! from JavaScript and map to these snake_case parameters. Commands
//! that touch SQLite or disk are `async` and run that work through
//! `run_blocking`, off the UI/main thread and the async runtime
//! threads; the LAN status commands only read in-memory state and
//! stay synchronous.

use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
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

/// The configured library for informational reads: never errors
/// over a folder that is currently missing, so a vanished folder
/// can still be named (and replaced from settings). Parsing is
/// the same one `resolve_library_to_open` uses
/// (`AppSettings::load` field by field, damaged-file recovery
/// included); only the missing explicit folder error differs, so
/// every surface names the same folder for the same settings
/// content.
fn configured_library(config_dir: &Path) -> Library {
    Library::configured(config_dir)
}

/// Make `path` absolute against `base` and collapse `.`/`..`
/// segments lexically, without touching the filesystem. Relative
/// paths from settings resolve against the config folder, never
/// the process current folder, so the GUI and the sidecar binary
/// agree on the folder whatever directory each was started from.
fn absolute_against(base: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Lower-cased component texts of the lexical absolute form, for
/// comparisons that must agree across spellings (`a/./b`, trailing
/// separators) on every platform.
fn component_keys(path: &Path) -> Vec<String> {
    crate::core::library::absolute_lexical(path)
        .components()
        .map(|c| {
            let text = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) {
                text.to_lowercase()
            } else {
                text
            }
        })
        .collect()
}

fn paths_equal_lexical(a: &Path, b: &Path) -> bool {
    component_keys(a) == component_keys(b)
}

/// True when `child` is `parent` itself or sits below it,
/// component-wise (`lib` is not inside `lib2`). Lexical only: no
/// filesystem access, so it also works for destinations that do
/// not exist yet.
fn path_within_or_equal(child: &Path, parent: &Path) -> bool {
    let child_key = component_keys(child);
    let parent_key = component_keys(parent);
    child_key.len() >= parent_key.len() && child_key[..parent_key.len()] == parent_key[..]
}

/// Resolve as much of `path` as already exists and append the
/// missing tail lexically, so a destination below a symbolic-link
/// or junction parent compares by the folder it would really land
/// in even though the destination itself does not exist yet.
fn canonical_with_missing_tail(path: &Path) -> PathBuf {
    let mut existing = crate::core::library::absolute_lexical(path);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                existing.pop();
            }
            None => break,
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.iter().rev() {
        resolved.push(part);
    }
    resolved
}

/// Refuse a write destination inside the configured library root:
/// exporting, backing up, or restoring into the library folder
/// would let the output be ingested as library content later. The
/// lexical check is repeated on canonicalized paths so a symlinked
/// or junction parent cannot smuggle the destination inside.
fn ensure_destination_outside_library(root: &Path, dest: &Path) -> Result<(), String> {
    let refusal = || {
        format!(
            "مقصد داخل پوشه‌ی کتابخانه است: {}؛ پوشه‌ای بیرون کتابخانه انتخاب کن.",
            dest.display()
        )
    };
    if path_within_or_equal(dest, root) {
        return Err(refusal());
    }
    if path_within_or_equal(
        &canonical_with_missing_tail(dest),
        &canonical_with_missing_tail(root),
    ) {
        return Err(refusal());
    }
    Ok(())
}

/// True when nothing at all is inside `path`; any read error counts
/// as non-empty, so an unreadable folder is never treated as a
/// fresh library folder.
fn dir_is_empty(path: &Path) -> bool {
    match std::fs::read_dir(path) {
        Ok(mut read) => read.next().is_none(),
        Err(_) => false,
    }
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

/// How the catalog of a resolved library may be opened: a folder
/// that already carries a catalog opens without creating anything,
/// while a first-run folder (missing or empty) uses the creating
/// open that establishes its schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CatalogOpenMode {
    Create,
    Existing,
}

/// Resolve the library a normal open should use. A first run (no
/// settings file, or no explicit folder named in it) resolves to
/// the default folder and the usual create-on-open path follows.
/// A settings file that explicitly names a folder which is no
/// longer there, names a file instead of a folder, or names a
/// non-empty folder without a catalog is an error instead:
/// opening the default would silently start an empty library
/// under a familiar name. A non-empty default folder without a
/// catalog is refused the same way. An explicit empty folder
/// still becomes a library on first open, as before. Resolution
/// itself creates nothing.
fn resolve_library_to_open(config_dir: &Path) -> Result<Library, String> {
    Ok(resolve_library_with_mode_at(config_dir, &crate::core::library::default_library_path())?.0)
}

/// `resolve_library_to_open` with the default folder supplied by
/// the caller and the catalog opening mode beside the library, so
/// command work opens an existing catalog without ever recreating
/// one that vanished after resolution.
fn resolve_library_with_mode_at(
    config_dir: &Path,
    default_root: &Path,
) -> Result<(Library, CatalogOpenMode), String> {
    if let Ok(text) = std::fs::read_to_string(config_dir.join("settings.json")) {
        if let Some(explicit) = explicit_library_path_from_raw(&text) {
            let explicit_path = absolute_against(config_dir, Path::new(&explicit));
            if !explicit_path.exists() {
                return Err(format!(
                    "پوشه‌ی کتابخانه‌ی تنظیم‌شده پیدا نشد: {}؛ آن را برگردان یا از تنظیمات، پوشه‌ی دیگری برای کتابخانه انتخاب کن.",
                    explicit_path.display()
                ));
            }
            if !explicit_path.is_dir() {
                return Err(format!(
                    "پوشه‌ی کتابخانه‌ی تنظیم‌شده یک پوشه نیست: {}؛ آن را برگردان یا از تنظیمات، پوشه‌ی دیگری برای کتابخانه انتخاب کن.",
                    explicit_path.display()
                ));
            }
            let has_catalog = explicit_path.join("catalog.db").is_file();
            if !has_catalog && !dir_is_empty(&explicit_path) {
                return Err(format!(
                    "پوشه‌ی کتابخانه‌ی تنظیم‌شده کتابخانه‌ای ندارد: {}؛ catalog.db در آن پیدا نشد و پوشه خالی نیست. آن را برگردان یا از تنظیمات، پوشه‌ی دیگری برای کتابخانه انتخاب کن.",
                    explicit_path.display()
                ));
            }
            let mode = if has_catalog {
                CatalogOpenMode::Existing
            } else {
                CatalogOpenMode::Create
            };
            return Ok((Library::new(explicit_path), mode));
        }
    }
    if default_root.is_dir()
        && !default_root.join("catalog.db").is_file()
        && !dir_is_empty(default_root)
    {
        return Err(format!(
            "پوشه‌ی پیش‌فرض کتابخانه کتابخانه‌ای ندارد: {}؛ catalog.db در آن پیدا نشد و پوشه خالی نیست. از تنظیمات، پوشه‌ی دیگری برای کتابخانه انتخاب کن.",
            default_root.display()
        ));
    }
    let mode = if default_root.join("catalog.db").is_file() {
        CatalogOpenMode::Existing
    } else {
        CatalogOpenMode::Create
    };
    Ok((Library::new(default_root.to_path_buf()), mode))
}

/// Upper bound on library jobs running at once on blocking threads.
/// The operation guards already serialize name-changing work; this
/// gate also keeps bursts of read-only commands from starting an
/// unbounded number of catalog connections and blocking threads.
const MAX_BLOCKING_JOBS: usize = 8;
static BLOCKING_GATE: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(MAX_BLOCKING_JOBS);

/// Run blocking library work off the UI thread and flatten the
/// join result into the command error type.
async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let _permit = BLOCKING_GATE
        .acquire()
        .await
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Resolve the library for one command call, keeping the config
/// folder and the resolved root beside the `Library` so the
/// blocking work can re-check both before it touches anything.
fn resolved_for_command(
    app: &tauri::AppHandle,
) -> Result<(Library, PathBuf, PathBuf, CatalogOpenMode), String> {
    let dir = config_dir(app)?;
    let (lib, mode) =
        resolve_library_with_mode_at(&dir, &crate::core::library::default_library_path())?;
    let root = lib.root().to_path_buf();
    Ok((lib, dir, root, mode))
}

/// Fail when the configured library root no longer matches the one
/// resolved at command call start. A library switch that completed
/// while this call waited for a blocking thread must not leave the
/// work landing in the previous library.
fn ensure_library_unchanged(config_dir: &Path, expected_root: &Path) -> Result<(), String> {
    let current = resolve_library_to_open(config_dir)?;
    if paths_equal_lexical(current.root(), expected_root) {
        Ok(())
    } else {
        Err("کتابخانه در حین انجام عملیات تغییر کرد؛ عملیات انجام نشد. دوباره تلاش کن.".to_string())
    }
}

/// Run blocking library work only after re-resolving the
/// configured root inside the blocking closure and confirming it
/// is still the root the call started with. The shared operation
/// guard is taken inside the closure before that re-check and
/// held until the work returns, so a library switch cannot land
/// part-way through the operation, in this process or another one
/// holding the same folder.
async fn run_blocking_guarded<T, F>(
    config_dir: PathBuf,
    expected_root: PathBuf,
    work: F,
) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    run_blocking(move || {
        let mut op_guard = LibraryOpGuard::try_shared()?;
        op_guard.acquire_file(&expected_root, false, OP_LOCK_WAIT)?;
        ensure_library_unchanged(&config_dir, &expected_root)?;
        work()
    })
    .await
}

/// Open the catalog in the mode resolution decided and refuse it
/// clearly when expected columns are missing. A folder resolved
/// with an existing catalog opens without creating anything, so a
/// catalog deleted after resolution errors instead of being
/// recreated empty, and a symbolic-link catalog is refused
/// outright. The creating open (first run only) ensures the
/// schema, which fills in missing tables but cannot repair a
/// table that already exists with the wrong shape; the column
/// check names those gaps instead of failing later with a raw
/// SQL error.
fn connect_validated(lib: &Library, mode: CatalogOpenMode) -> Result<rusqlite::Connection, String> {
    let conn = match mode {
        CatalogOpenMode::Create => lib.connect()?,
        CatalogOpenMode::Existing => {
            if stored_file_is_symlink(&lib.db_path()) {
                return Err("کاتالوگ کتابخانه یک پیوند نمادین است و باز نشد.".to_string());
            }
            lib.connect_existing()?
        }
    };
    crate::core::db::validate_expected_columns(&conn)?;
    Ok(conn)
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

/// Refusal used while a library-location change is in flight.
const SWITCH_IN_PROGRESS_ERROR: &str = "تغییر کتابخانه در حال انجام است؛ کمی صبر کن.";

/// How long the cross-process file lock is waited on before an
/// operation is refused. Long operations in another process (a
/// copy during relocation, a large import) outlast this bound and
/// the caller can simply retry.
const OP_LOCK_WAIT: Duration = Duration::from_secs(10);

/// One library operation at a time across processes is too strict
/// (a listing may run beside an import), so ordinary work shares
/// the lock and only a location change takes it exclusively: a
/// switch then refuses to start while work is running, and no
/// operation can start while a switch holds the lock. The
/// in-process layer is tried without waiting; the file layer
/// (`.darspack-op.lock` in the library folder, created on first
/// use and never deleted) is then waited on for a bounded time.
/// Acquisition order is always in-process first, file second. A
/// folder that does not exist yet (first run) skips the file
/// layer entirely — the lock never creates library folders.
static LIBRARY_OP_LOCK: RwLock<()> = RwLock::new(());

struct LibraryOpGuard {
    // Field order is drop order: the file lock releases before
    // the in-process guard.
    _file: Option<FileLockGuard>,
    _read: Option<RwLockReadGuard<'static, ()>>,
    _write: Option<RwLockWriteGuard<'static, ()>>,
}

impl LibraryOpGuard {
    fn try_shared() -> Result<LibraryOpGuard, String> {
        let read = match LIBRARY_OP_LOCK.try_read() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(SWITCH_IN_PROGRESS_ERROR.to_string())
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        };
        Ok(LibraryOpGuard {
            _file: None,
            _read: read,
            _write: None,
        })
    }

    fn try_exclusive() -> Result<LibraryOpGuard, String> {
        let write = match LIBRARY_OP_LOCK.try_write() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(SWITCH_IN_PROGRESS_ERROR.to_string())
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        };
        Ok(LibraryOpGuard {
            _file: None,
            _read: None,
            _write: write,
        })
    }

    /// Take the cross-process layer on `root` (shared or
    /// exclusive), waiting at most `timeout` for it.
    fn acquire_file(
        &mut self,
        root: &Path,
        exclusive: bool,
        timeout: Duration,
    ) -> Result<(), String> {
        self._file = acquire_file_lock(root, exclusive, timeout)?;
        Ok(())
    }
}

/// Handle to the cross-process lock file. Dropping it releases
/// the OS lock and closes the handle; the file itself stays.
struct FileLockGuard {
    file: std::fs::File,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        unlock_file_os(&self.file);
    }
}

/// Take an advisory lock on `<root>/.darspack-op.lock`, polling
/// until `timeout` passes. Returns `Ok(None)` when the folder
/// does not exist yet: first-run creation holds only the
/// in-process layer, and locking must never create the folder.
fn acquire_file_lock(
    root: &Path,
    exclusive: bool,
    timeout: Duration,
) -> Result<Option<FileLockGuard>, String> {
    if !root.is_dir() {
        return Ok(None);
    }
    let lock_path = root.join(".darspack-op.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(&lock_path)
        .map_err(|e| format!("قفل کتابخانه باز نشد: {e}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        if try_lock_file_os(&file, exclusive)? {
            return Ok(Some(FileLockGuard { file }));
        }
        let now = Instant::now();
        if now >= deadline {
            let message = if exclusive {
                SWITCH_IN_PROGRESS_ERROR
            } else {
                "کتابخانه در حال تغییر است؛ کمی صبر کن."
            };
            return Err(message.to_string());
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

#[cfg(unix)]
fn try_lock_file_os(file: &std::fs::File, exclusive: bool) -> Result<bool, String> {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_SH: i32 = 1;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    // SAFETY: `file` is a live handle owned by the caller for the
    // whole call, and `flock` only touches the kernel lock table
    // for that descriptor.
    let operation = (if exclusive { LOCK_EX } else { LOCK_SH }) | LOCK_NB;
    let rc = unsafe { flock(file.as_raw_fd(), operation) };
    if rc == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        // EWOULDBLOCK: 11 on Linux, 35 on macOS.
        Some(11) | Some(35) => Ok(false),
        _ => Err(format!("قفل کتابخانه گرفته نشد: {error}")),
    }
}

#[cfg(unix)]
fn unlock_file_os(file: &std::fs::File) {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_UN: i32 = 8;
    // SAFETY: same live handle as the locking call; unlocking a
    // descriptor that holds no lock is a no-op in the kernel.
    let _ = unsafe { flock(file.as_raw_fd(), LOCK_UN) };
}

#[cfg(windows)]
fn try_lock_file_os(file: &std::fs::File, exclusive: bool) -> Result<bool, String> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            file: *mut std::ffi::c_void,
            flags: u32,
            reserved: u32,
            number_of_bytes_to_lock_low: u32,
            number_of_bytes_to_lock_high: u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    #[repr(C)]
    #[allow(dead_code)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut std::ffi::c_void,
    }
    let flags = LOCKFILE_FAIL_IMMEDIATELY
        | if exclusive {
            LOCKFILE_EXCLUSIVE_LOCK
        } else {
            0
        };
    let mut overlapped: Overlapped = unsafe { std::mem::zeroed() };
    // SAFETY: the handle belongs to the live `file` for the whole
    // call, and `overlapped` is a zeroed OVERLAPPED block that
    // outlives the call. A zero result (lock violation, reported
    // as an OS error) means another holder has the lock: report
    // contention and let the caller poll.
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            flags,
            0,
            u32::MAX,
            0,
            &mut overlapped as *mut Overlapped as *mut std::ffi::c_void,
        )
    };
    Ok(ok != 0)
}

#[cfg(windows)]
fn unlock_file_os(file: &std::fs::File) {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn UnlockFileEx(
            file: *mut std::ffi::c_void,
            reserved: u32,
            number_of_bytes_to_lock_low: u32,
            number_of_bytes_to_lock_high: u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }
    #[repr(C)]
    #[allow(dead_code)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut std::ffi::c_void,
    }
    let mut overlapped: Overlapped = unsafe { std::mem::zeroed() };
    // SAFETY: same live handle and zeroed block as the locking
    // call; the byte range matches the one taken there.
    let _ = unsafe {
        UnlockFileEx(
            file.as_raw_handle(),
            0,
            u32::MAX,
            0,
            &mut overlapped as *mut Overlapped as *mut std::ffi::c_void,
        )
    };
}

#[cfg(not(any(windows, unix)))]
fn try_lock_file_os(_file: &std::fs::File, _exclusive: bool) -> Result<bool, String> {
    Ok(true)
}

#[cfg(not(any(windows, unix)))]
fn unlock_file_os(_file: &std::fs::File) {}

/// Remove one entry `cleanup_restored_destination` knows the
/// restore created. A symbolic link entry loses only the link
/// itself, never its target.
fn remove_restored_entry(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Err(_) => {}
        Ok(md) if md.file_type().is_symlink() => {
            let _ = std::fs::remove_file(path);
        }
        Ok(md) if md.is_dir() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Remove only the known library entries a backup restore created
/// in its destination, after a post-restore step failed, so the
/// same folder can be retried as the (empty) destination again.
/// Unrelated entries are never touched.
fn cleanup_restored_destination(dest: &Path) {
    for name in [
        "catalog.db",
        "catalog.db-wal",
        "catalog.db-shm",
        "catalog.db-journal",
        "feedback.jsonl",
        "feedback_pending.json",
        "feedback_draft.json",
    ] {
        remove_restored_entry(&dest.join(name));
    }
    for name in ["files", ".trash", ".trash_meta"] {
        remove_restored_entry(&dest.join(name));
    }
}

/// The LAN server keeps serving the library it was started on, so a
/// location change while it runs would strand phones on the old
/// folder while the app itself moved on. Refuse until sharing stops.
fn ensure_lan_stopped(state: &LanShared) -> Result<(), String> {
    if lan::status(state).running {
        return Err("اشتراک‌گذاری شبکه روشن است؛ پیش از تغییر کتابخانه آن را خاموش کن.".to_string());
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
pub async fn app_info(app: tauri::AppHandle) -> AppInfo {
    // The only IO here is reading `settings.json`, which still runs
    // on a blocking thread like every other settings read.
    let library_path = match config_dir(&app) {
        Ok(dir) => run_blocking(move || {
            Ok(configured_library(&dir)
                .root()
                .to_string_lossy()
                .into_owned())
        })
        .await
        .unwrap_or_default(),
        Err(_) => String::new(),
    };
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
pub async fn mcp_setup_info(app: tauri::AppHandle) -> Result<McpSetupInfo, String> {
    let lib = lib_for(&app)?;
    let library = lib.root().to_path_buf();
    // Resolving the sidecar next to the executable stats the
    // filesystem, so the launch building runs on a blocking thread.
    run_blocking(move || {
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
            opencode_config_json: mcp_launch::config_json(&mcp_launch::build_opencode_config(
                &launch,
            )),
        })
    })
    .await
}

/// Open (creating if needed) the configured library and return its summary.
#[tauri::command]
pub async fn open_library(app: tauri::AppHandle) -> Result<LibrarySummary, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let conn = connect_validated(&lib, catalog_mode)?;
        lib.summary(&conn)
    })
    .await
}

#[tauri::command]
pub async fn list_files(app: tauri::AppHandle) -> Result<Vec<FileRow>, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let conn = connect_validated(&lib, catalog_mode)?;
        lib.list_files(&conn)
    })
    .await
}

/// Executable and script extensions that need an explicit
/// confirmation before the OS viewer is handed the file. Mirrors
/// the blocklist applied to LAN uploads.
const BLOCKED_OPEN_EXTS: &[&str] = &[
    ".exe",
    ".dll",
    ".sys",
    ".drv",
    ".com",
    ".scr",
    ".cpl",
    ".ocx",
    ".bat",
    ".cmd",
    ".ps1",
    ".psm1",
    ".psd1",
    ".vbs",
    ".vbe",
    ".js",
    ".jse",
    ".wsf",
    ".wsh",
    ".hta",
    ".msi",
    ".msp",
    ".msm",
    ".apk",
    ".appx",
    ".appxbundle",
    ".msix",
    ".msixbundle",
    ".gadget",
    ".jar",
    ".py",
    ".pyw",
    ".pyc",
    ".sh",
    ".bash",
    ".zsh",
    ".pl",
    ".rb",
    ".php",
    ".reg",
    ".inf",
    ".lnk",
    ".pif",
    ".application",
    ".scf",
    ".sct",
    ".url",
    ".webloc",
    ".desktop",
    ".msc",
    ".chm",
    ".jnlp",
    ".appref-ms",
];

/// The extension carried by one name, if any. Trailing dots and
/// spaces are stripped first, matching how the OS resolves the
/// handed-over path.
fn name_extension(name: &str) -> Option<String> {
    let trimmed = name.trim_end_matches(['.', ' ']).to_lowercase();
    let dot = trimmed.rfind('.')?;
    if dot == 0 {
        return None;
    }
    Some(trimmed[dot..].to_string())
}

/// The blocked extension carried by either name, if any.
fn blocked_open_extension(stored_name: &str, original_name: &str) -> Option<String> {
    [stored_name, original_name].iter().find_map(|name| {
        name_extension(name).filter(|ext| BLOCKED_OPEN_EXTS.contains(&ext.as_str()))
    })
}

/// Active-content extensions: not blocked outright, but the OS
/// viewer renders or runs their contents, so opening one asks for
/// the same explicit confirmation as a blocked extension instead
/// of handing the file over silently.
const CONFIRM_OPEN_EXTS: &[&str] = &[".html", ".htm", ".xhtml", ".svg", ".xml", ".swf"];

/// The active-content extension carried by either name, if any.
fn confirm_open_extension(stored_name: &str, original_name: &str) -> Option<String> {
    [stored_name, original_name].iter().find_map(|name| {
        name_extension(name).filter(|ext| CONFIRM_OPEN_EXTS.contains(&ext.as_str()))
    })
}

/// The extension needing confirmation before opening, if any:
/// a blocked extension first, then an active-content one.
fn required_open_confirmation(stored_name: &str, original_name: &str) -> Option<String> {
    blocked_open_extension(stored_name, original_name)
        .or_else(|| confirm_open_extension(stored_name, original_name))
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

/// How long per-open temp copies are kept before a later open
/// reaps them. Seven days is far beyond any viewer session, so a
/// copy still in use is never removed underneath its viewer.
const OPEN_TEMP_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

/// True for the `<pid>-<counter>-<nanos>` subfolder names
/// `temp_open_path` creates: three non-empty all-digit parts.
/// Anything else inside the temp root is not ours and is left
/// exactly as it is.
fn open_temp_name_is_ours(name: &str) -> bool {
    let parts: Vec<&str> = name.split('-').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// True when a temp folder modified at `modified` is older than
/// the keep bound at `now`. A modification time in the future
/// counts as fresh.
fn open_temp_dir_is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .map(|age| age.as_secs() > OPEN_TEMP_MAX_AGE_SECS)
        .unwrap_or(false)
}

/// Best-effort sweep of per-open temp folders older than the keep
/// bound, inside our own temp root only. Runs opportunistically
/// from `temp_open_path`; every failure is ignored, since a stale
/// copy left behind is harmless next to a failed open.
fn reap_stale_open_temp_dirs() {
    let root = std::env::temp_dir().join("darspack-open");
    let Ok(read) = std::fs::read_dir(&root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !open_temp_name_is_ours(&name) {
            continue;
        }
        let Ok(md) = entry.metadata() else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_dir() {
            continue;
        }
        let modified = md.modified().unwrap_or(now);
        if open_temp_dir_is_stale(modified, now) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A fresh temp path for opening one stored file by its plain
/// stored name, inside its own subfolder of the system temp
/// folder. A separate folder per open keeps concurrent opens —
/// and a viewer that is still reading an earlier copy — from
/// ever sharing (and clobbering) one path. Each new open first
/// reaps temp folders past the keep bound.
fn temp_open_path(stored_name: &str) -> Result<PathBuf, String> {
    reap_stale_open_temp_dirs();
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

/// True when the stored path itself is a symlink. The final
/// component is checked without following it: a link placed where
/// a stored copy belongs must not steer the open (or the copy)
/// outside the library files folder.
fn stored_file_is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|md| md.file_type().is_symlink())
        .unwrap_or(false)
}

/// Hand one stored file to the OS default viewer (double-click in the
/// file manager, like the Python app). The row must exist and the
/// stored copy must be on disk; opening is fire-and-forget. A file
/// with an executable, script, or active-content extension opens
/// only when `confirm_open` is true; until then the call fails
/// with a machine-readable confirmation error and nothing is
/// opened. A stored copy that is itself a symlink is refused.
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let conn = connect_validated(&lib, catalog_mode)?;
        // One targeted row lookup instead of listing the whole
        // library to find this file.
        let row = lib
            .file_by_id(&conn, file_id)?
            .ok_or_else(|| "این فایل در کتابخانه پیدا نشد.".to_string())?;
        if !crate::core::library::is_plain_stored_name(&row.stored_name) {
            return Err(format!("نام نامعتبر در کتابخانه: {}", row.stored_name));
        }
        let path = lib.root().join("files").join(&row.stored_name);
        if stored_file_is_symlink(&path) {
            return Err("فایل ذخیره‌شده یک پیوند نمادین است و باز نشد.".to_string());
        }
        if !path.is_file() {
            return Err("فایل روی دیسک پیدا نشد؛ شاید جابه‌جا شده است.".to_string());
        }
        if let Some(ext) = required_open_confirmation(&row.stored_name, &row.original_name) {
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
        lib.seed_sample(&mut conn)?;
        lib.summary(&conn)
    })
    .await
}

#[tauri::command]
pub async fn list_trash(app: tauri::AppHandle) -> Vec<TrashEntry> {
    let (lib, dir, expected_root, _catalog_mode) = match resolved_for_command(&app) {
        Ok(resolved) => resolved,
        Err(_) => return Vec::new(),
    };
    run_blocking_guarded(dir, expected_root, move || Ok(lib.list_trash()))
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub async fn import_files(
    app: tauri::AppHandle,
    paths: Vec<String>,
    school_year: Option<String>,
) -> Result<ImportReport, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    let detect = AppSettings::load(&dir).detect_from_content;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
        lib.import_paths(&mut conn, &paths, school_year, detect, false)
    })
    .await
}

#[tauri::command]
pub async fn delete_files(app: tauri::AppHandle, ids: Vec<i64>) -> Result<BatchOutcome, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
        lib.delete_files(&mut conn, &ids)
    })
    .await
}

#[tauri::command]
pub async fn restore_trash(
    app: tauri::AppHandle,
    trash_names: Vec<String>,
) -> Result<BatchOutcome, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
        lib.purge_trash(&mut conn, &trash_names)
    })
    .await
}

#[tauri::command]
pub async fn empty_trash(app: tauri::AppHandle) -> Result<BatchOutcome, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    let dest_abs = absolute_against(&dir, Path::new(dest.trim()));
    run_blocking_guarded(dir, expected_root, move || {
        ensure_destination_outside_library(lib.root(), &dest_abs)?;
        let conn = connect_validated(&lib, catalog_mode)?;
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
            &dest_abs,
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    let detect = AppSettings::load(&dir).detect_from_content;
    run_blocking_guarded(dir, expected_root, move || {
        let mut conn = connect_validated(&lib, catalog_mode)?;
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
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    let dest_abs = absolute_against(&dir, Path::new(dest.trim()));
    run_blocking_guarded(dir, expected_root, move || {
        ensure_destination_outside_library(lib.root(), &dest_abs)?;
        // The backup snapshot carries the catalog availability
        // flags, so refresh them explicitly before it is taken;
        // the export hashes every file in any case.
        {
            let conn = connect_validated(&lib, catalog_mode)?;
            lib.reconcile_available(&conn)?;
        }
        package::backup_library(&lib, &dest_abs)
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
    // The switch guard is taken first inside the blocking closure,
    // so the LAN-stopped check, the destination check, and the
    // settings write are atomic against a LAN start (which takes
    // the same guard). A cloned sharing handle crosses into the
    // closure; the guard itself never leaves the blocking thread.
    let shared = state.inner().clone();
    let dir = config_dir(&app)?;
    let dest_root = absolute_against(&dir, Path::new(dest.trim()));
    run_blocking(move || {
        let mut op_guard = LibraryOpGuard::try_exclusive()?;
        ensure_lan_stopped(&shared)?;
        let current = resolve_library_to_open(&dir)?;
        op_guard.acquire_file(current.root(), true, OP_LOCK_WAIT)?;
        ensure_destination_outside_library(current.root(), &dest_root)?;
        package::restore_backup(Path::new(&zip_path), &dest_root)?;
        let restored = Library::new(dest_root.clone());
        let restored_result = (|| -> Result<LibrarySummary, String> {
            validate_catalog_for_switch(&dest_root)?;
            let summary = {
                let conn = connect_validated(&restored, CatalogOpenMode::Existing)?;
                restored.summary(&conn)?
            };
            let restored_path = dest_root.to_string_lossy().into_owned();
            AppSettings::update(&dir, |settings| {
                settings.library_path = Some(restored_path.clone());
            })?;
            Ok(summary)
        })();
        if restored_result.is_err() {
            cleanup_restored_destination(&dest_root);
        }
        restored_result
    })
    .await
}

#[tauri::command]
pub async fn get_library_path(app: tauri::AppHandle) -> Result<String, String> {
    let dir = config_dir(&app)?;
    run_blocking(move || {
        Ok(configured_library(&dir)
            .root()
            .to_string_lossy()
            .into_owned())
    })
    .await
}

#[tauri::command]
pub async fn get_stats(app: tauri::AppHandle) -> Result<crate::core::stats::Stats, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    run_blocking_guarded(dir, expected_root, move || {
        let conn = connect_validated(&lib, catalog_mode)?;
        crate::core::stats::library_stats(&conn)
    })
    .await
}

#[tauri::command]
pub async fn get_history(
    app: tauri::AppHandle,
    limit: Option<i64>,
) -> Result<Vec<crate::core::stats::ActivityEntry>, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    let limit = limit.unwrap_or(200).clamp(1, 2000);
    run_blocking_guarded(dir, expected_root, move || {
        let conn = connect_validated(&lib, catalog_mode)?;
        crate::core::stats::activity_history(&conn, limit)
    })
    .await
}

#[tauri::command]
pub async fn submit_feedback(
    app: tauri::AppHandle,
    payload: crate::core::feedback::FeedbackPayload,
) -> Result<crate::core::feedback::FeedbackResult, String> {
    let (lib, dir, expected_root, catalog_mode) = resolved_for_command(&app)?;
    // Log first on a short-lived connection (rusqlite's Connection is
    // not Send, so no reference to it may live across the POST await).
    // The write itself runs on a blocking thread; only owned values
    // (the library root and the category) cross into the closure.
    let root = lib.root().to_path_buf();
    let category = payload.category.clone();
    run_blocking_guarded(dir.clone(), expected_root.clone(), move || {
        let log_lib = Library::new(root);
        let conn = connect_validated(&log_lib, catalog_mode)?;
        let _ = crate::core::db::log(&conn, "feedback", &category);
        Ok(())
    })
    .await?;
    // Re-check the root and read the endpoint settings on a blocking
    // thread before the local-first write inside the submit.
    let (feedback_endpoint, feedback_form_url) = {
        let check_dir = dir.clone();
        let check_root = expected_root.clone();
        run_blocking(move || {
            ensure_library_unchanged(&check_dir, &check_root)?;
            let settings = AppSettings::load(&check_dir);
            Ok((settings.feedback_endpoint, settings.feedback_form_url))
        })
        .await?
    };
    crate::core::feedback::submit_feedback(&lib, &payload, feedback_endpoint, feedback_form_url)
        .await
}

/// Generous cap for one feedback draft, in serialized bytes. A
/// draft is a form's worth of text; anything past the cap is
/// refused before it reaches disk.
const MAX_FEEDBACK_DRAFT_BYTES: usize = 1024 * 1024;

/// Refuse a draft whose serialized form exceeds the cap.
fn validate_feedback_draft_size(draft: &serde_json::Value) -> Result<(), String> {
    let len = serde_json::to_string(draft)
        .map(|text| text.len())
        .unwrap_or(0);
    if len > MAX_FEEDBACK_DRAFT_BYTES {
        return Err("پیش‌نویس بازخورد بیش از حد بزرگ است و ذخیره نشد.".to_string());
    }
    Ok(())
}

#[tauri::command]
pub async fn get_feedback_draft(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let (lib, dir, expected_root, _catalog_mode) = resolved_for_command(&app)?;
    let root = lib.root().to_path_buf();
    run_blocking_guarded(dir, expected_root, move || {
        Ok(crate::core::feedback::load_draft(&root))
    })
    .await
}

#[tauri::command]
pub async fn save_feedback_draft(
    app: tauri::AppHandle,
    draft: serde_json::Value,
) -> Result<(), String> {
    let (lib, dir, expected_root, _catalog_mode) = resolved_for_command(&app)?;
    let root = lib.root().to_path_buf();
    run_blocking_guarded(dir, expected_root, move || {
        validate_feedback_draft_size(&draft)?;
        crate::core::feedback::save_draft(&root, &draft)
    })
    .await
}

#[tauri::command]
pub async fn clear_feedback_draft(app: tauri::AppHandle) {
    let (lib, dir, expected_root, _catalog_mode) = match resolved_for_command(&app) {
        Ok(resolved) => resolved,
        Err(_) => return,
    };
    let root = lib.root().to_path_buf();
    let _ = run_blocking_guarded(dir, expected_root, move || {
        crate::core::feedback::clear_draft(&root);
        Ok(())
    })
    .await;
}

/// The opt-in content-detection setting (off by default).
#[tauri::command]
pub async fn get_detect_from_content(app: tauri::AppHandle) -> bool {
    match config_dir(&app) {
        Ok(dir) => run_blocking(move || Ok(AppSettings::load(&dir).detect_from_content))
            .await
            .unwrap_or(false),
        Err(_) => false,
    }
}

#[tauri::command]
pub async fn set_detect_from_content(app: tauri::AppHandle, value: bool) -> Result<bool, String> {
    let dir = config_dir(&app)?;
    run_blocking(move || {
        let updated = AppSettings::update(&dir, |settings| {
            settings.detect_from_content = value;
        })?;
        Ok(updated.detect_from_content)
    })
    .await
}

/// Start LAN sharing on the configured library (fresh PIN). The
/// 30-minute auto-stop is armed unless `auto_stop` is false. The
/// library-switch guard is held across the resolve and the start,
/// so starting sharing and changing the library folder are atomic
/// against each other: the server always serves the folder that
/// was configured when it started.
#[tauri::command]
pub fn lan_start(
    app: tauri::AppHandle,
    state: tauri::State<'_, LanShared>,
    auto_stop: Option<bool>,
) -> Result<LanInfo, String> {
    let mut op_guard = LibraryOpGuard::try_exclusive()?;
    let lib = lib_for(&app)?;
    op_guard.acquire_file(lib.root(), true, OP_LOCK_WAIT)?;
    lan::start(&state, lib.root().to_path_buf(), auto_stop.unwrap_or(true))
}

/// Arm or disarm the 30-minute auto-stop of the running session.
/// The three commands below touch only in-memory sharing state
/// (no disk work), so they stay synchronous.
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
    // The switch guard is taken first inside the blocking closure,
    // so the LAN-stopped check, the resolve, the copy, and the
    // settings write are atomic against a LAN start and against
    // another location change.
    let dest = dest.trim().to_string();
    if dest.is_empty() {
        return Err("پوشه‌ی مقصد خالی است".to_string());
    }
    let shared = state.inner().clone();
    let dir = config_dir(&app)?;
    let dest_abs = absolute_against(&dir, Path::new(&dest));
    run_blocking(move || {
        let mut op_guard = LibraryOpGuard::try_exclusive()?;
        ensure_lan_stopped(&shared)?;
        let lib = resolve_library_to_open(&dir)?;
        op_guard.acquire_file(lib.root(), true, OP_LOCK_WAIT)?;
        let new_root = crate::core::library::relocate_to(&lib, &dest_abs)?;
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
    // The switch guard is taken first inside the blocking closure,
    // so the LAN-stopped check, the target validation, and the
    // settings write are atomic against a LAN start and against
    // another location change.
    let shared = state.inner().clone();
    let dir = config_dir(&app)?;
    run_blocking(move || {
        let mut op_guard = LibraryOpGuard::try_exclusive()?;
        ensure_lan_stopped(&shared)?;
        op_guard.acquire_file(
            &Library::configured(&dir).root().to_path_buf(),
            true,
            OP_LOCK_WAIT,
        )?;
        // The target is fully validated before the update below;
        // the closure itself only assigns the validated value. The
        // current folder comes from the informational resolution,
        // so replacing a vanished folder works here even though
        // opening it fails with a clear error.
        let validated_path: Option<String> = match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let current = Library::configured(&dir).root().to_path_buf();
                let target = absolute_against(&dir, Path::new(p.trim()));
                let validated = crate::core::library::validate_switch_target(&current, &target)?;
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
        let text = serde_json::json!({"libraryPath": library_dir.to_string_lossy()}).to_string();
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
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some("000001.pdf")
        );
        assert_eq!(
            second.file_name().and_then(|n| n.to_str()),
            Some("000001.pdf")
        );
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

    #[test]
    fn relative_explicit_folder_resolves_against_the_config_dir() {
        let dir = temp_config_dir("relativeexplicit");
        let library_dir = dir.join("my-library");
        std::fs::create_dir_all(&library_dir).unwrap();
        write_settings(&dir, "{\"libraryPath\": \"my-library\"}");
        let lib = resolve_library_to_open(&dir).unwrap();
        assert_eq!(
            lib.root(),
            crate::core::library::absolute_lexical(&library_dir).as_path()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_nonempty_folder_without_catalog_is_refused_and_creates_nothing() {
        let dir = temp_config_dir("vanishedcatalog");
        let library_dir = dir.join("my-library");
        std::fs::create_dir_all(&library_dir).unwrap();
        std::fs::write(library_dir.join("note.txt"), "x").unwrap();
        let text = serde_json::json!({"libraryPath": library_dir.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let err = resolve_library_to_open(&dir)
            .map(|lib| lib.root().to_path_buf())
            .unwrap_err();
        assert!(err.contains("catalog.db"), "error names the catalog: {err}");
        assert!(
            !library_dir.join("catalog.db").exists(),
            "resolution recreates nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaged_explicit_nonempty_folder_without_catalog_is_refused() {
        let dir = temp_config_dir("vanishedcatalogdamaged");
        let library_dir = dir.join("my-library");
        std::fs::create_dir_all(&library_dir).unwrap();
        std::fs::write(library_dir.join("note.txt"), "x").unwrap();
        let quoted = serde_json::to_string(&library_dir.to_string_lossy().into_owned()).unwrap();
        write_settings(&dir, &format!("{{\"libraryPath\": {quoted},"));
        let err = resolve_library_to_open(&dir)
            .map(|lib| lib.root().to_path_buf())
            .unwrap_err();
        assert!(err.contains("catalog.db"), "error names the catalog: {err}");
        assert!(!library_dir.join("catalog.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_empty_folder_resolves_and_creates_nothing_yet() {
        let dir = temp_config_dir("explicit-empty");
        let library_dir = dir.join("my-library");
        std::fs::create_dir_all(&library_dir).unwrap();
        let text = serde_json::json!({"libraryPath": library_dir.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let lib = resolve_library_to_open(&dir).unwrap();
        assert_eq!(
            lib.root(),
            crate::core::library::absolute_lexical(&library_dir).as_path()
        );
        assert!(!library_dir.join("catalog.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_change_detection_compares_components() {
        let base = temp_config_dir("rootchanged");
        let lib = base.join("lib");
        assert!(paths_equal_lexical(&lib, &lib.join(".")));
        assert!(paths_equal_lexical(&lib.join("sub").join(".."), &lib));
        assert!(!paths_equal_lexical(&lib, &base.join("lib2")));
        assert!(!paths_equal_lexical(&lib, &base.join("other").join("lib")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ensure_unchanged_passes_then_fails_after_settings_switch() {
        let dir = temp_config_dir("ensureunchanged");
        let first = dir.join("first");
        let second = dir.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let text = serde_json::json!({"libraryPath": first.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let expected = crate::core::library::absolute_lexical(&first);
        assert!(ensure_library_unchanged(&dir, &expected).is_ok());
        let text2 = serde_json::json!({"libraryPath": second.to_string_lossy()}).to_string();
        write_settings(&dir, &text2);
        let err = ensure_library_unchanged(&dir, &expected).unwrap_err();
        assert!(err.contains("تغییر کرد"), "clear change error: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn destination_inside_library_is_refused_component_wise() {
        let base = temp_config_dir("destinside");
        let root = base.join("lib");
        assert!(ensure_destination_outside_library(&root, &root.join("x.zip")).is_err());
        assert!(ensure_destination_outside_library(&root, &root).is_err());
        assert!(
            ensure_destination_outside_library(&root, &root.join("files").join("000001.pdf"))
                .is_err()
        );
        assert!(
            ensure_destination_outside_library(&root, &base.join("lib2").join("x.zip")).is_ok()
        );
        assert!(ensure_destination_outside_library(&root, &base.join("out.zip")).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn required_confirmation_covers_active_content_and_blocked_names() {
        assert_eq!(
            required_open_confirmation("000001.html", "page.html").as_deref(),
            Some(".html")
        );
        assert_eq!(
            required_open_confirmation("000001.pdf", "drawing.SVG").as_deref(),
            Some(".svg")
        );
        assert_eq!(
            required_open_confirmation("000001.xml", "data.xml").as_deref(),
            Some(".xml")
        );
        assert_eq!(
            required_open_confirmation("000001.swf", "old.swf").as_deref(),
            Some(".swf")
        );
        assert_eq!(
            required_open_confirmation("000001.exe", "page.html").as_deref(),
            Some(".exe")
        );
        assert_eq!(required_open_confirmation("000001.pdf", "درس.pdf"), None);
    }

    #[test]
    fn temp_reap_rules_use_age_and_our_own_names_only() {
        let now = SystemTime::now();
        assert!(open_temp_dir_is_stale(
            now - std::time::Duration::from_secs(8 * 24 * 60 * 60),
            now
        ));
        assert!(!open_temp_dir_is_stale(
            now - std::time::Duration::from_secs(24 * 60 * 60),
            now
        ));
        assert!(!open_temp_dir_is_stale(
            now + std::time::Duration::from_secs(60),
            now
        ));
        assert!(open_temp_name_is_ours("1234-5-6789"));
        assert!(!open_temp_name_is_ours("darspack-open"));
        assert!(!open_temp_name_is_ours("1234-x-6789"));
        assert!(!open_temp_name_is_ours("1234-5"));
        assert!(!open_temp_name_is_ours("1234-5-6-7"));
        assert!(!open_temp_name_is_ours("-5-6"));
    }

    #[test]
    fn feedback_draft_size_cap_refuses_oversized_drafts() {
        assert!(validate_feedback_draft_size(&serde_json::json!({"message": "سلام"})).is_ok());
        let oversized = serde_json::Value::String("x".repeat(MAX_FEEDBACK_DRAFT_BYTES + 1));
        assert!(validate_feedback_draft_size(&oversized).is_err());
    }

    #[test]
    fn catalog_with_missing_columns_is_refused_after_connect() {
        let dir = temp_config_dir("missingcolumns");
        let root = dir.join("library");
        std::fs::create_dir_all(&root).unwrap();
        let catalog = root.join("catalog.db");
        {
            let conn = crate::core::db::connect(&catalog).unwrap();
            conn.execute_batch("CREATE TABLE files (id INTEGER PRIMARY KEY);")
                .unwrap();
        }
        let lib = Library::new(root.clone());
        let err = connect_validated(&lib, CatalogOpenMode::Existing)
            .err()
            .unwrap_or_default();
        assert!(
            err.contains("files."),
            "error names the missing columns: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stored_symlink_check_is_false_for_regular_and_missing_paths() {
        let dir = temp_config_dir("symlinkcheck");
        let file = dir.join("000001.pdf");
        std::fs::write(&file, "x").unwrap();
        assert!(!stored_file_is_symlink(&file));
        assert!(!stored_file_is_symlink(&dir.join("absent.pdf")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stored_symlink_check_is_true_for_a_symlink() {
        let dir = temp_config_dir("symlinktrue");
        let target = dir.join("target.pdf");
        std::fs::write(&target, "x").unwrap();
        let link = dir.join("000001.pdf");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(stored_file_is_symlink(&link));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_valued_explicit_folder_is_refused_and_creates_nothing() {
        let dir = temp_config_dir("explicitfile");
        let file = dir.join("not-a-folder.txt");
        std::fs::write(&file, "x").unwrap();
        let text = serde_json::json!({"libraryPath": file.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let missing_default = dir.join("default-library");
        let err = resolve_library_with_mode_at(&dir, &missing_default)
            .map(|(lib, _mode)| lib.root().to_path_buf())
            .unwrap_err();
        assert!(err.contains("پوشه نیست"), "file refusal is clear: {err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
        assert!(!missing_default.exists(), "resolution creates nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nonempty_default_without_catalog_is_refused_but_missing_is_first_run() {
        let dir = temp_config_dir("defaultnonempty");
        let default_root = dir.join("default-library");
        std::fs::create_dir_all(&default_root).unwrap();
        std::fs::write(default_root.join("note.txt"), "x").unwrap();
        let err = resolve_library_with_mode_at(&dir, &default_root)
            .map(|(lib, _mode)| lib.root().to_path_buf())
            .unwrap_err();
        assert!(err.contains("catalog.db"), "error names the catalog: {err}");
        assert!(!default_root.join("catalog.db").exists());
        // A wholly missing default folder still resolves as a
        // first run in create mode.
        let absent = dir.join("absent-library");
        let (_lib, mode) = resolve_library_with_mode_at(&dir, &absent).unwrap();
        assert_eq!(mode, CatalogOpenMode::Create);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_catalog_resolves_existing_and_a_deleted_catalog_is_not_recreated() {
        let dir = temp_config_dir("existingmode");
        let root = dir.join("library");
        std::fs::create_dir_all(&root).unwrap();
        {
            let conn = Library::new(root.clone()).connect().unwrap();
            drop(conn);
        }
        let text = serde_json::json!({"libraryPath": root.to_string_lossy()}).to_string();
        write_settings(&dir, &text);
        let absent_default = dir.join("default-library");
        let (lib, mode) = resolve_library_with_mode_at(&dir, &absent_default).unwrap();
        assert_eq!(mode, CatalogOpenMode::Existing);
        std::fs::remove_file(root.join("catalog.db")).unwrap();
        assert!(connect_validated(&lib, mode).is_err());
        assert!(
            !root.join("catalog.db").exists(),
            "an existing-mode open recreates nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_catalog_is_refused_on_existing_open() {
        let dir = temp_config_dir("cataloglink");
        let root = dir.join("library");
        std::fs::create_dir_all(&root).unwrap();
        let target = dir.join("elsewhere.db");
        std::fs::write(&target, "not a catalog").unwrap();
        std::os::unix::fs::symlink(&target, root.join("catalog.db")).unwrap();
        let lib = Library::new(root.clone());
        let err = connect_validated(&lib, CatalogOpenMode::Existing).unwrap_err();
        assert!(err.contains("پیوند نمادین"), "clear refusal: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_operation_guard_refuses_exclusive_until_released() {
        let shared = LibraryOpGuard::try_shared().unwrap();
        assert!(LibraryOpGuard::try_exclusive().is_err());
        drop(shared);
        let _exclusive = LibraryOpGuard::try_exclusive().unwrap();
    }

    #[test]
    fn operation_file_lock_shared_blocks_exclusive_until_released() {
        let dir = temp_config_dir("opfilelock");
        let root = dir.join("library");
        std::fs::create_dir_all(&root).unwrap();
        let shared = acquire_file_lock(&root, false, Duration::from_millis(200))
            .unwrap()
            .expect("shared lock taken");
        let refused = acquire_file_lock(&root, true, Duration::from_millis(200));
        assert!(
            matches!(refused, Err(_)),
            "exclusive is refused while shared is held"
        );
        drop(shared);
        let exclusive = acquire_file_lock(&root, true, Duration::from_millis(200))
            .unwrap()
            .expect("exclusive lock taken after release");
        assert!(root.join(".darspack-op.lock").is_file());
        drop(exclusive);
        assert!(
            root.join(".darspack-op.lock").is_file(),
            "the lock file itself is never deleted"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restored_destination_cleanup_removes_only_known_entries() {
        let dir = temp_config_dir("restorecleanup");
        let dest = dir.join("dest");
        std::fs::create_dir_all(dest.join("files")).unwrap();
        std::fs::create_dir_all(dest.join(".trash")).unwrap();
        std::fs::write(dest.join("catalog.db"), "x").unwrap();
        std::fs::write(dest.join("catalog.db-wal"), "x").unwrap();
        std::fs::write(dest.join("catalog.db-shm"), "x").unwrap();
        std::fs::write(dest.join("files").join("000001.pdf"), "x").unwrap();
        std::fs::write(dest.join("feedback.jsonl"), "x").unwrap();
        std::fs::write(dest.join("feedback_pending.json"), "x").unwrap();
        std::fs::write(dest.join("keep.txt"), "keep").unwrap();
        cleanup_restored_destination(&dest);
        assert!(!dest.join("catalog.db").exists());
        assert!(!dest.join("catalog.db-wal").exists());
        assert!(!dest.join("files").exists());
        assert!(!dest.join(".trash").exists());
        assert!(!dest.join("feedback.jsonl").exists());
        assert_eq!(
            std::fs::read_to_string(dest.join("keep.txt")).unwrap(),
            "keep"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn destination_through_a_symlink_parent_is_refused() {
        let dir = temp_config_dir("destlink");
        let root = dir.join("library");
        std::fs::create_dir_all(&root).unwrap();
        let alias = dir.join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(ensure_destination_outside_library(&root, &alias.join("out.zip")).is_err());
        assert!(ensure_destination_outside_library(&root, &dir.join("out.zip")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
