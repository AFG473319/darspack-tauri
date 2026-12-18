//! App settings persisted as `settings.json` in the OS config dir
//! (Tauri `app_config_dir`). Separate from the catalog: settings describe
//! this machine's view of the app (which library folder is active,
//! opt-in detection, feedback endpoint), while the catalog is the
//! portable library itself. A missing or damaged file falls back to
//! defaults — never a crash.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Tauri bundle identifier (must match `tauri.conf.json`).
pub const APP_IDENTIFIER: &str = "io.github.afg473319.darspack";

/// Serializes load/save within this process. Kept private to this
/// module: `load` and `save` each take it briefly, and `update`
/// holds it across a whole read-modify-write cycle. Callers that
/// already hold a different lock (for example the library-switch
/// lock in `commands.rs`) take this one second, inside a single
/// load or save, so lock order stays consistent and no path waits
/// on itself. A cross-process lock file (below) is taken second,
/// after this mutex, around the same read-modify-write cycles, so
/// two processes writing settings cannot interleave either.
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

/// How long a settings write waits for the cross-process lock
/// before giving up. A normal write cycle takes milliseconds, so
/// the bound only matters when a live holder is somehow stuck.
const SETTINGS_LOCK_WAIT: Duration = Duration::from_secs(10);

/// Fallback lock files (platforms without an advisory lock, see
/// below) carry a token instead, and one is treated as left
/// behind only when it is far older than any wait: breaking a
/// live holder's lock file must never be the quick path.
const SETTINGS_LOCK_STALE_AFTER: Duration = Duration::from_secs(120);

/// The cross-process settings lock. On platforms with an OS
/// advisory lock the guard simply holds the lock file open with
/// the lock taken on it: the operating system releases the lock
/// when the handle closes or the process dies, so there is no
/// stale lock to break and the lock file itself is never
/// deleted (removing a locked file would let the next holder
/// lock a different inode than a racing waiter). The fallback
/// path carries a unique token in a `create_new` file instead.
struct SettingsFileGuard {
    path: PathBuf,
    token: Option<String>,
    file: std::fs::File,
}

impl Drop for SettingsFileGuard {
    fn drop(&mut self) {
        if let Some(token) = &self.token {
            if std::fs::read_to_string(&self.path).ok().as_deref() == Some(token.as_str()) {
                let _ = std::fs::remove_file(&self.path);
            }
        } else {
            #[cfg(any(windows, unix))]
            unlock_settings_file(&self.file);
        }
    }
}

/// True when a fallback lock file modified at `modified` is older
/// than the stale bound at `now`. A modification time in the
/// future (clock skew) counts as fresh, never stale.
#[allow(dead_code)]
fn settings_lock_is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .map(|age| age > SETTINGS_LOCK_STALE_AFTER)
        .unwrap_or(false)
}

#[cfg(windows)]
mod windows_lock {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    /// The byte range locked is the single byte at offset zero;
    /// the overlapped structure only carries that range.
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            file: *mut c_void,
            flags: u32,
            reserved: u32,
            lock_low: u32,
            lock_high: u32,
            overlapped: *mut Overlapped,
        ) -> i32;
        fn UnlockFileEx(
            file: *mut c_void,
            reserved: u32,
            lock_low: u32,
            lock_high: u32,
            overlapped: *mut Overlapped,
        ) -> i32;
    }

    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0004;

    fn zeroed_overlapped() -> Overlapped {
        Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: std::ptr::null_mut(),
        }
    }

    pub fn try_lock(file: &std::fs::File) -> bool {
        let mut overlapped = zeroed_overlapped();
        // SAFETY: `file` is an open handle kept alive by the
        // caller for the whole lock, `overlapped` is a valid
        // zero-initialised structure for this call, and the
        // arguments name a one-byte exclusive range that fails
        // at once instead of waiting when it is taken.
        let locked = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        locked != 0
    }

    pub fn unlock(file: &std::fs::File) {
        let mut overlapped = zeroed_overlapped();
        // SAFETY: same handle and range discipline as `try_lock`;
        // releasing a range this handle does not hold simply
        // fails, which the caller ignores.
        let _ = unsafe {
            UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut overlapped)
        };
    }
}

#[cfg(unix)]
mod unix_lock {
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    const LOCK_UN: i32 = 8;

    pub fn try_lock(file: &std::fs::File) -> bool {
        // SAFETY: `file` is an open descriptor kept alive by the
        // caller for the whole lock; flock with LOCK_EX|LOCK_NB
        // either takes the exclusive lock without waiting or
        // returns -1 at once.
        unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 }
    }

    pub fn unlock(file: &std::fs::File) {
        // SAFETY: same descriptor discipline as `try_lock`.
        let _ = unsafe { flock(file.as_raw_fd(), LOCK_UN) };
    }
}

#[cfg(windows)]
fn try_lock_settings_file(file: &std::fs::File) -> bool {
    windows_lock::try_lock(file)
}

#[cfg(windows)]
fn unlock_settings_file(file: &std::fs::File) {
    windows_lock::unlock(file);
}

#[cfg(unix)]
fn try_lock_settings_file(file: &std::fs::File) -> bool {
    unix_lock::try_lock(file)
}

#[cfg(unix)]
fn unlock_settings_file(file: &std::fs::File) {
    unix_lock::unlock(file);
}

fn settings_lock_busy_error() -> String {
    "خطا در ذخیره تنظیمات: تنظیمات در جای دیگری در حال تغییر است؛ دوباره تلاش کن.".to_string()
}

/// Take the cross-process settings lock for `config_dir`, waiting
/// a bounded time for a live holder. Callers keep the in-process
/// settings mutex first and this lock second, everywhere.
fn acquire_settings_file_lock(config_dir: &Path) -> Result<SettingsFileGuard, String> {
    acquire_settings_file_lock_with_wait(config_dir, SETTINGS_LOCK_WAIT)
}

fn acquire_settings_file_lock_with_wait(
    config_dir: &Path,
    wait: Duration,
) -> Result<SettingsFileGuard, String> {
    std::fs::create_dir_all(config_dir).map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
    let path = config_dir.join(".settings.lock");
    let deadline = Instant::now() + wait;
    #[cfg(any(windows, unix))]
    {
        // Advisory-lock path: open (creating if needed, never
        // truncating) and poll the non-blocking lock until the
        // bound. The file stays in place for the next holder.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&path)
            .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
        loop {
            if try_lock_settings_file(&file) {
                return Ok(SettingsFileGuard {
                    path,
                    token: None,
                    file,
                });
            }
            if Instant::now() >= deadline {
                return Err(settings_lock_busy_error());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        // Fallback for platforms without an advisory lock: a
        // `create_new` token file. A stale file is broken only
        // by renaming it aside and rechecking its token, so a
        // live holder's replacement is never removed blind.
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let token = temp_suffix();
                    let _ = write!(file, "{token}");
                    let _ = file.flush();
                    return Ok(SettingsFileGuard {
                        path,
                        token: Some(token),
                        file,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|md| md.modified())
                        .map(|modified| {
                            settings_lock_is_stale(modified, SystemTime::now())
                        })
                        .unwrap_or(false);
                    if stale {
                        let token_before = std::fs::read_to_string(&path).ok();
                        let aside = config_dir
                            .join(format!(".settings.lock.stale-{}", temp_suffix()));
                        if std::fs::rename(&path, &aside).is_ok() {
                            let token_after = std::fs::read_to_string(&aside).ok();
                            if token_after == token_before {
                                let _ = std::fs::remove_file(&aside);
                            } else if std::fs::symlink_metadata(&path).is_err() {
                                let _ = std::fs::rename(&aside, &path);
                            }
                            continue;
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(settings_lock_busy_error());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(format!("خطا در ذخیره تنظیمات: {e}")),
            }
        }
    }
}

/// True for a drive-letter or UNC spelling, which counts as already
/// absolute for a stored path even when this build would not parse
/// it as one. A stored value is machine data; this only keeps such
/// a spelling from being rewritten as a relative path.
fn looks_like_windows_absolute(text: &str) -> bool {
    let bytes = text.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || text.starts_with("\\\\")
}

/// Collapse `.` and `..` segments of an already joined path,
/// without touching the filesystem.
fn collapse_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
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

/// The stored library path as written back: a relative stored value
/// is resolved against the config folder (never the process current
/// folder, which differs between launch styles) and stored in that
/// absolute form. Blank and already-absolute spellings pass through
/// unchanged.
fn normalize_stored_library_path(config_dir: &Path, stored: &str) -> String {
    if stored.trim().is_empty() {
        return stored.to_string();
    }
    let path = PathBuf::from(stored);
    if path.is_absolute() || looks_like_windows_absolute(stored) {
        return stored.to_string();
    }
    collapse_lexical(&config_dir.join(&path))
        .to_string_lossy()
        .into_owned()
}

/// Counter making every temp file name unique within the process,
/// even for back-to-back saves on different threads.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn lock_settings() -> MutexGuard<'static, ()> {
    match SETTINGS_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn temp_suffix() -> String {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{counter}-{nanos}", std::process::id())
}

/// The OS config directory for this app, resolved without Tauri so
/// standalone binaries (the MCP server) find the same settings file
/// the desktop app writes.
pub fn platform_config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join(APP_IDENTIFIER);
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join("AppData")
                    .join("Roaming")
                    .join(APP_IDENTIFIER);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join(APP_IDENTIFIER);
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join(".config")
                    .join(APP_IDENTIFIER);
            }
        }
    }
    PathBuf::from(".")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    /// User-chosen library folder; None = the platform default.
    pub library_path: Option<String>,
    /// Opt-in content detection at import.
    pub detect_from_content: bool,
    /// Optional online feedback endpoint URL (empty = local-only).
    pub feedback_endpoint: Option<String>,
    /// Optional web form used as the «open in browser» fallback.
    pub feedback_form_url: Option<String>,
}

/// Best-effort recovery of the library folder from a damaged
/// `settings.json` (for example one truncated mid-write): if the file
/// still holds a readable `"libraryPath"` string, that folder wins
/// over the default, instead of silently opening an empty default
/// library. The recovered value passes through the same stored-path
/// normalization as a parsed one (relative spellings resolve against
/// the config folder), and it is kept even when the folder is
/// currently missing, matching the valid-file explicit handling:
/// resolution reports a named folder that is gone instead of quietly
/// substituting another one. Only the library path is recovered;
/// every other value falls back to its default.
fn recovered_library_path(text: &str, config_dir: &Path) -> Option<String> {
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
        Some(normalize_stored_library_path(config_dir, &value))
    }
}

/// One string field from a parsed settings object. A missing,
/// null, or wrongly-typed value yields `None` for this field
/// alone, leaving every other field untouched.
fn string_field(map: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    match map.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

impl AppSettings {
    pub fn load(config_dir: &Path) -> Self {
        let _guard = lock_settings();
        Self::load_unlocked(config_dir)
    }

    /// Parse field by field: one badly-typed field falls back to
    /// its default without discarding the valid fields around it,
    /// and unrecognized keys are ignored here (a later `save`
    /// carries them over from disk, see `save_unlocked`).
    fn load_unlocked(config_dir: &Path) -> Self {
        let path = config_dir.join("settings.json");
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => AppSettings {
                library_path: string_field(&map, "libraryPath")
                    .map(|s| normalize_stored_library_path(config_dir, &s)),
                detect_from_content: map
                    .get("detectFromContent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                feedback_endpoint: string_field(&map, "feedbackEndpoint"),
                feedback_form_url: string_field(&map, "feedbackFormUrl"),
            },
            Ok(_) => AppSettings {
                library_path: recovered_library_path(&text, config_dir),
                ..AppSettings::default()
            },
            Err(_) => AppSettings {
                library_path: recovered_library_path(&text, config_dir),
                ..AppSettings::default()
            },
        }
    }

    /// Load, mutate, and save as one locked cycle, so two callers
    /// updating different fields cannot overwrite each other with
    /// stale copies. The cycle holds the in-process settings lock
    /// and then the cross-process lock file (see
    /// `acquire_settings_file_lock`), so the same protection covers
    /// writers in other processes. The closure runs while the locks
    /// are held: keep it to plain field changes, without calling
    /// `load` or `save` inside (those take the same locks). A
    /// relative `library_path` set by the closure is stored in its
    /// config-folder absolute form.
    pub fn update<F>(config_dir: &Path, mutate: F) -> Result<Self, String>
    where
        F: FnOnce(&mut Self),
    {
        let _guard = lock_settings();
        let _file_guard = acquire_settings_file_lock(config_dir)?;
        let mut settings = Self::load_unlocked(config_dir);
        mutate(&mut settings);
        if let Some(stored) = settings.library_path.clone() {
            settings.library_path =
                Some(normalize_stored_library_path(config_dir, &stored));
        }
        settings.save_unlocked(config_dir)?;
        Ok(settings)
    }

    /// Write settings atomically: serialize to a sibling temp file,
    /// flush it to disk, then rename over `settings.json`. A crash
    /// mid-write leaves the previous file intact instead of a torn
    /// one (a torn file would lose the configured library folder).
    /// The write takes the same cross-process lock file as
    /// `update`, after the in-process lock.
    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let _guard = lock_settings();
        let _file_guard = acquire_settings_file_lock(config_dir)?;
        self.save_unlocked(config_dir)
    }

    fn save_unlocked(&self, config_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(config_dir)
            .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
        let target = config_dir.join("settings.json");
        // Carry over keys this build does not know, read from the
        // file being replaced, so a round trip through older or
        // newer settings data keeps them intact.
        let text = {
            let mut value = serde_json::to_value(self)
                .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
            if let Value::Object(obj) = &mut value {
                if let Ok(existing_text) = std::fs::read_to_string(&target) {
                    if let Ok(Value::Object(existing)) =
                        serde_json::from_str::<Value>(&existing_text)
                    {
                        for (key, old_value) in existing {
                            obj.entry(key).or_insert(old_value);
                        }
                    }
                }
            }
            serde_json::to_string_pretty(&value)
                .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?
        };
        let tmp_path =
            config_dir.join(format!(".settings.json.tmp-{}", temp_suffix()));
        let write_result = (|| -> Result<(), String> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp_path)
                .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
            file.write_all(text.as_bytes())
                .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))
        })();
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
        std::fs::rename(&tmp_path, config_dir.join("settings.json")).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("خطا در ذخیره تنظیمات: {e}")
        })?;
        // Flush the directory entry where directory handles can be
        // synced; platforms that refuse them skip this step.
        if let Ok(dir) = std::fs::File::open(config_dir) {
            dir.sync_all()
                .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
        }
        Ok(())
    }

    /// The folder the app should open: the user's override when set,
    /// otherwise the platform default (`DarsPackTauriLibrary`). An
    /// override pointing at a file (not a folder) falls back to the
    /// default, so a bad value can never brick every launch. Stored
    /// relative overrides are already resolved against the config
    /// folder by `load`/`update` (see
    /// `normalize_stored_library_path`), so the same library resolves
    /// the same way in every process; a relative value built directly
    /// in memory is made absolute against the current folder here as
    /// a fallback.
    pub fn effective_library_path(&self) -> PathBuf {
        match &self.library_path {
            Some(p) if !p.trim().is_empty() => {
                let path = PathBuf::from(p);
                if path.exists() && !path.is_dir() {
                    super::library::default_library_path()
                } else {
                    super::library::absolute_lexical(&path)
                }
            }
            _ => super::library::default_library_path(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "darspack-settingstest-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn effective_path_falls_back_when_override_is_a_file() {
        let dir = temp_dir("fileoverride");
        let file = dir.join("not-a-folder.txt");
        std::fs::write(&file, "x").unwrap();
        let settings = AppSettings {
            library_path: Some(file.to_string_lossy().into_owned()),
            ..AppSettings::default()
        };
        assert_eq!(
            settings.effective_library_path(),
            super::super::library::default_library_path()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_path_makes_a_relative_override_absolute() {
        let settings = AppSettings {
            library_path: Some("some/relative-library".to_string()),
            ..AppSettings::default()
        };
        let effective = settings.effective_library_path();
        assert!(effective.is_absolute(), "{effective:?}");
        assert!(effective.ends_with(Path::new("some").join("relative-library")));
    }

    #[test]
    fn load_recovers_library_path_from_damaged_settings() {
        let dir = temp_dir("damaged");
        let library = dir.join("my-library");
        std::fs::create_dir_all(&library).unwrap();
        let quoted = serde_json::to_string(&library.to_string_lossy().into_owned()).unwrap();
        // Truncated after the library line: not valid JSON overall.
        let damaged = format!("{{\"libraryPath\": {quoted}, \"detectFromContent\": tru");
        std::fs::write(dir.join("settings.json"), damaged).unwrap();
        let loaded = AppSettings::load(&dir);
        assert_eq!(
            loaded.library_path.as_deref(),
            Some(library.to_string_lossy().as_ref())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_round_trips_and_leaves_no_temp_file() {
        let dir = temp_dir("roundtrip");
        let settings = AppSettings {
            library_path: Some("C:\\somewhere\\library".to_string()),
            detect_from_content: true,
            ..AppSettings::default()
        };
        settings.save(&dir).unwrap();
        // A second save must replace the first (rename over existing).
        settings.save(&dir).unwrap();
        let loaded = AppSettings::load(&dir);
        assert_eq!(loaded.library_path, settings.library_path);
        assert!(loaded.detect_from_content);
        let tmp =
            dir.join(format!(".settings.json.tmp-{}", std::process::id()));
        assert!(!tmp.exists(), "temp settings file left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_keeps_valid_fields_when_one_field_has_wrong_type() {
        let dir = temp_dir("wrongtype-bool");
        let text = serde_json::to_string(&serde_json::json!({
            "libraryPath": "C:\\somewhere\\library",
            "detectFromContent": "yes",
            "feedbackEndpoint": "https://example.invalid/hook",
            "feedbackFormUrl": "https://example.invalid/form"
        }))
        .unwrap();
        std::fs::write(dir.join("settings.json"), text).unwrap();
        let loaded = AppSettings::load(&dir);
        assert_eq!(loaded.library_path.as_deref(), Some("C:\\somewhere\\library"));
        assert!(!loaded.detect_from_content);
        assert_eq!(
            loaded.feedback_endpoint.as_deref(),
            Some("https://example.invalid/hook")
        );
        assert_eq!(
            loaded.feedback_form_url.as_deref(),
            Some("https://example.invalid/form")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_keeps_valid_fields_when_library_path_has_wrong_type() {
        let dir = temp_dir("wrongtype-library");
        let text = serde_json::to_string(&serde_json::json!({
            "libraryPath": 123,
            "detectFromContent": true,
            "feedbackEndpoint": "https://example.invalid/hook",
            "feedbackFormUrl": null
        }))
        .unwrap();
        std::fs::write(dir.join("settings.json"), text).unwrap();
        let loaded = AppSettings::load(&dir);
        assert_eq!(loaded.library_path, None);
        assert!(loaded.detect_from_content);
        assert_eq!(
            loaded.feedback_endpoint.as_deref(),
            Some("https://example.invalid/hook")
        );
        assert_eq!(loaded.feedback_form_url, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_preserves_unknown_fields_from_existing_file() {
        let dir = temp_dir("unknown-fields");
        let text = serde_json::to_string(&serde_json::json!({
            "libraryPath": "C:\\somewhere\\library",
            "detectFromContent": false,
            "futureOption": {"nested": true}
        }))
        .unwrap();
        std::fs::write(dir.join("settings.json"), text).unwrap();
        let mut settings = AppSettings::load(&dir);
        settings.detect_from_content = true;
        settings.save(&dir).unwrap();
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(saved["futureOption"], serde_json::json!({"nested": true}));
        assert_eq!(saved["detectFromContent"], serde_json::json!(true));
        assert_eq!(
            saved["libraryPath"],
            serde_json::json!("C:\\somewhere\\library")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_mutates_one_field_and_keeps_the_rest() {
        let dir = temp_dir("update");
        let initial = AppSettings {
            library_path: Some("C:\\somewhere\\library".to_string()),
            feedback_endpoint: Some("https://example.invalid/hook".to_string()),
            ..AppSettings::default()
        };
        initial.save(&dir).unwrap();
        let updated = AppSettings::update(&dir, |s| {
            s.detect_from_content = true;
        })
        .unwrap();
        assert!(updated.detect_from_content);
        assert_eq!(updated.library_path, initial.library_path);
        assert_eq!(updated.feedback_endpoint, initial.feedback_endpoint);
        let loaded = AppSettings::load(&dir);
        assert!(loaded.detect_from_content);
        assert_eq!(loaded.library_path, initial.library_path);
        assert_eq!(loaded.feedback_endpoint, initial.feedback_endpoint);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_saves_leave_a_valid_file_and_no_temp() {
        let dir = temp_dir("concurrent-saves");
        std::thread::scope(|scope| {
            for i in 0..4usize {
                let dir = &dir;
                scope.spawn(move || {
                    for _ in 0..5 {
                        let settings = AppSettings {
                            library_path: Some(format!("lib-{i}")),
                            detect_from_content: true,
                            ..AppSettings::default()
                        };
                        settings.save(dir).unwrap();
                    }
                });
            }
        });
        let loaded = AppSettings::load(&dir);
        assert!(loaded.detect_from_content);
        // Relative stored values load in config-folder absolute form.
        let library = loaded.library_path.unwrap_or_default();
        assert!(library.contains("lib-"), "unexpected value: {library}");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp-"), "temp settings file left behind: {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_resolves_a_relative_stored_path_against_the_config_dir() {
        let dir = temp_dir("relative-stored");
        std::fs::write(dir.join("settings.json"), "{\"libraryPath\": \"my-library\"}")
            .unwrap();
        let loaded = AppSettings::load(&dir);
        let expected = dir.join("my-library");
        assert_eq!(
            loaded.library_path.as_deref(),
            Some(expected.to_string_lossy().as_ref())
        );
        assert_eq!(loaded.effective_library_path(), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_recovers_a_missing_folder_from_damaged_settings() {
        let dir = temp_dir("damaged-missing");
        let missing = dir.join("gone-library");
        let quoted = serde_json::to_string(&missing.to_string_lossy().into_owned()).unwrap();
        let damaged = format!("{{\"libraryPath\": {quoted}, \"detectFromContent\": tru");
        std::fs::write(dir.join("settings.json"), damaged).unwrap();
        let loaded = AppSettings::load(&dir);
        assert_eq!(
            loaded.library_path.as_deref(),
            Some(missing.to_string_lossy().as_ref())
        );
        assert!(!missing.exists(), "recovery creates nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_stores_a_relative_library_path_in_absolute_form() {
        let dir = temp_dir("update-relative");
        let updated = AppSettings::update(&dir, |s| {
            s.library_path = Some("some/relative-library".to_string());
        })
        .unwrap();
        let expected = dir.join("some").join("relative-library");
        assert_eq!(updated.library_path, Some(expected.to_string_lossy().into_owned()));
        let loaded = AppSettings::load(&dir);
        assert_eq!(loaded.library_path, updated.library_path);
        // The lock file itself may stay behind; what matters is
        // that the lock is free again once the update is done.
        let guard = acquire_settings_file_lock(&dir).unwrap();
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_lock_excludes_a_second_handle_until_release() {
        let dir = temp_dir("filelock");
        let guard = acquire_settings_file_lock(&dir).unwrap();
        // A second handle cannot take the lock while it is held,
        // even with a short wait.
        assert!(acquire_settings_file_lock_with_wait(&dir, Duration::from_millis(60))
            .is_err());
        drop(guard);
        // After release the next handle takes it at once.
        let guard = acquire_settings_file_lock_with_wait(&dir, Duration::from_millis(500))
            .unwrap();
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drive_letter_spelling_is_kept_as_already_absolute() {
        let dir = PathBuf::from("config");
        assert_eq!(
            normalize_stored_library_path(&dir, r"C:\somewhere\library"),
            r"C:\somewhere\library"
        );
        assert_eq!(
            normalize_stored_library_path(&dir, r"\\server\share\library"),
            r"\\server\share\library"
        );
    }

    #[test]
    fn stale_lock_detection_uses_the_age_bound() {
        let now = SystemTime::now();
        assert!(settings_lock_is_stale(
            now - Duration::from_secs(300),
            now
        ));
        assert!(!settings_lock_is_stale(
            now - Duration::from_secs(1),
            now
        ));
        assert!(!settings_lock_is_stale(
            now + Duration::from_secs(30),
            now
        ));
    }
}
