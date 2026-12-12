//! Feedback (بازخورد): local-first, like the Python app.
//!
//! Submitting saves the entry to `feedback.jsonl` in the library FIRST
//! (a failed POST never loses it), queues it in `feedback_pending.json`,
//! then posts it to the configured endpoint with a hard timeout. The
//! network call runs on a Tauri async command, never the UI thread.
//! An empty endpoint means local-only — no network at all.

use crate::core::library::Library;
use crate::core::settings::{platform_config_dir, AppSettings};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// Same payload shape as the Python app (`build_feedback_payload`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackPayload {
    pub app: String,
    pub version: String,
    pub rating: Option<i64>,
    pub category: String,
    pub message: String,
    pub contact: String,
    pub sent_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackResult {
    pub saved_locally: bool,
    pub posted: bool,
    pub queued: bool,
    pub message: String,
}

fn append_json_line(path: &Path, value: &Value) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let line = serde_json::to_string(value).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

fn read_json(path: &Path, default: Value) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(default)
}

/// Save one entry locally, log it in the catalog, queue it, then POST
/// (when an endpoint is configured). Never loses feedback on a network
/// failure. `endpoint_override` comes from settings.json (empty = off).
pub async fn submit_feedback(
    lib: &Library,
    conn: &Connection,
    payload: &FeedbackPayload,
    endpoint_override: Option<String>,
    form_url: Option<String>,
) -> Result<FeedbackResult, String> {
    let root = lib.root();
    let value = serde_json::to_value(payload).map_err(|e| e.to_string())?;

    // 1. Save locally FIRST.
    let saved = append_json_line(&root.join("feedback.jsonl"), &value).is_ok();

    // 2. Queue for re-sending, with a mirror flag recording the local write.
    let pending_path = root.join("feedback_pending.json");
    let mut pending = read_json(&pending_path, json_value_array());
    if let Some(arr) = pending.as_array_mut() {
        arr.push(serde_json::json!({"payload": value.clone(), "mirrored": saved}));
    }
    let queued = std::fs::write(&pending_path, serde_json::to_string_pretty(&pending).unwrap_or_default()).is_ok();

    let _ = crate::core::db::log(conn, "feedback", &payload.category);

    // 3. Post in the background (when configured).
    let endpoint = endpoint_override
        .filter(|e| !e.trim().is_empty())
        .or_else(|| {
            let settings = AppSettings::load(&platform_config_dir());
            settings.feedback_endpoint.filter(|e| !e.trim().is_empty())
        });
    let Some(endpoint) = endpoint else {
        return Ok(FeedbackResult {
            saved_locally: saved,
            posted: false,
            queued,
            message: if let Some(url) = form_url.filter(|u| !u.trim().is_empty()) {
                format!("ذخیره شد؛ ارسال آنلاین تنظیم نشده است. فرم: {url}")
            } else {
                "ذخیره شد؛ ارسال آنلاین تنظیم نشده است.".to_string()
            },
        });
    };

    let posted = post_json(&endpoint, &value).await;
    if posted {
        // Remove this entry from the pending queue on success.
        let mut pending = read_json(&pending_path, json_value_array());
        if let Some(arr) = pending.as_array_mut() {
            arr.retain(|entry| entry.get("payload") != Some(&value));
        }
        let _ = std::fs::write(
            &pending_path,
            serde_json::to_string_pretty(&pending).unwrap_or_default(),
        );
    }

    Ok(FeedbackResult {
        saved_locally: saved,
        posted,
        queued,
        message: if posted {
            "ارسال و ذخیره شد".to_string()
        } else {
            "ذخیره شد؛ ارسال آنلاین ناموفق بود و در صف ماند.".to_string()
        },
    })
}

fn json_value_array() -> Value {
    Value::Array(Vec::new())
}

async fn post_json(endpoint: &str, payload: &Value) -> bool {
    if !(endpoint.starts_with("https://") || endpoint.starts_with("http://")) {
        return false;
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    match client
        .post(endpoint)
        .json(payload)
        .header("User-Agent", format!("DarsPack/{}", env!("CARGO_PKG_VERSION")))
        .send()
        .await
    {
        Ok(res) => res.status().is_success(),
        Err(_) => false,
    }
}

/// Load the feedback draft (the form is auto-saved as you type).
pub fn load_draft(root: &Path) -> Value {
    read_json(&root.join("feedback_draft.json"), Value::Null)
}

pub fn save_draft(root: &Path, draft: &Value) -> Result<(), String> {
    std::fs::write(
        root.join("feedback_draft.json"),
        serde_json::to_string_pretty(draft).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

pub fn clear_draft(root: &Path) {
    let _ = std::fs::remove_file(root.join("feedback_draft.json"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;
    use std::path::PathBuf;

    #[test]
    fn feedback_saves_locally_without_a_network() {
        let base: PathBuf = std::env::temp_dir().join(format!(
            "darspack-feedbacktest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let payload = FeedbackPayload {
            app: "DarsPack".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            rating: Some(5),
            category: "پیشنهاد".to_string(),
            message: "عالی است".to_string(),
            contact: String::new(),
            sent_at: "2026-12-12T00:00:00".to_string(),
        };
        // No endpoint configured for this temp app config → local-only.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let result = rt
            .block_on(submit_feedback(&lib, &conn, &payload, Some(String::new()), None))
            .unwrap();
        assert!(result.saved_locally);
        assert!(!result.posted);
        assert!(lib.root().join("feedback.jsonl").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }
}
