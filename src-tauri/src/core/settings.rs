//! App settings persisted as `settings.json` in the OS config dir
//! (Tauri `app_config_dir`). Separate from the catalog: settings describe
//! this machine's view of the app (which library folder is active,
//! opt-in detection, feedback endpoint), while the catalog is the
//! portable library itself. A missing or damaged file falls back to
//! defaults — never a crash.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tauri bundle identifier (must match `tauri.conf.json`).
pub const APP_IDENTIFIER: &str = "io.github.afg473319.darspack";

/// Serializes load/save within this process. Kept private to this
/// module: `load` and `save` each take it briefly, and `update`
/// holds it across a whole read-modify-write cycle. Callers that
/// already hold a different lock (for example the library-switch
/// lock in `commands.rs`) take this one second, inside a single
/// load or save, so lock order stays consistent and no path waits
/// on itself.
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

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
/// still holds a readable `"libraryPath"` string naming a real folder,
/// that folder wins over the default, instead of silently opening an
/// empty default library. Only the library path is recovered; every
/// other value falls back to its default.
fn recovered_library_path(text: &str) -> Option<String> {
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
    if PathBuf::from(&value).is_dir() {
        Some(value)
    } else {
        None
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
                library_path: string_field(&map, "libraryPath"),
                detect_from_content: map
                    .get("detectFromContent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                feedback_endpoint: string_field(&map, "feedbackEndpoint"),
                feedback_form_url: string_field(&map, "feedbackFormUrl"),
            },
            Ok(_) => AppSettings {
                library_path: recovered_library_path(&text),
                ..AppSettings::default()
            },
            Err(_) => AppSettings {
                library_path: recovered_library_path(&text),
                ..AppSettings::default()
            },
        }
    }

    /// Load, mutate, and save as one locked cycle, so two callers
    /// updating different fields cannot overwrite each other with
    /// stale copies. The closure runs while the lock is held:
    /// keep it to plain field changes, without calling `load` or
    /// `save` inside (those take the same lock).
    pub fn update<F>(config_dir: &Path, mutate: F) -> Result<Self, String>
    where
        F: FnOnce(&mut Self),
    {
        let _guard = lock_settings();
        let mut settings = Self::load_unlocked(config_dir);
        mutate(&mut settings);
        settings.save_unlocked(config_dir)?;
        Ok(settings)
    }

    /// Write settings atomically: serialize to a sibling temp file,
    /// flush it to disk, then rename over `settings.json`. A crash
    /// mid-write leaves the previous file intact instead of a torn
    /// one (a torn file would lose the configured library folder).
    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let _guard = lock_settings();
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
        })
    }

    /// The folder the app should open: the user's override when set,
    /// otherwise the platform default (`DarsPackTauriLibrary`). An
    /// override pointing at a file (not a folder) falls back to the
    /// default, so a bad value can never brick every launch. A
    /// relative override is made absolute against the current folder,
    /// so the same library resolves no matter how often it is read.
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
        let library = loaded.library_path.unwrap_or_default();
        assert!(library.starts_with("lib-"), "unexpected value: {library}");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp-"), "temp settings file left behind: {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
