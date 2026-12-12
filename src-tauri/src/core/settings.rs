//! App settings persisted as `settings.json` in the OS config dir
//! (Tauri `app_config_dir`). Separate from the catalog: settings describe
//! this machine's view of the app (which library folder is active,
//! opt-in detection, feedback endpoint), while the catalog is the
//! portable library itself. A missing or damaged file falls back to
//! defaults — never a crash.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Tauri bundle identifier (must match `tauri.conf.json`).
pub const APP_IDENTIFIER: &str = "io.github.afg473319.darspack";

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

impl AppSettings {
    pub fn load(config_dir: &Path) -> Self {
        let path = config_dir.join("settings.json");
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(config_dir)
            .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))?;
        std::fs::write(config_dir.join("settings.json"), text)
            .map_err(|e| format!("خطا در ذخیره تنظیمات: {e}"))
    }

    /// The folder the app should open: the user's override when set,
    /// otherwise the platform default (`DarsPackTauriLibrary`).
    pub fn effective_library_path(&self) -> PathBuf {
        match &self.library_path {
            Some(p) if !p.trim().is_empty() => PathBuf::from(p),
            _ => super::library::default_library_path(),
        }
    }
}
