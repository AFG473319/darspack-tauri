//! Feedback (بازخورد): local-first, like the Python app.
//!
//! Submitting saves the entry to `feedback.jsonl` in the library FIRST
//! (a failed POST never loses it), queues it in `feedback_pending.json`,
//! then posts it to the configured endpoint with a hard timeout. The
//! network call runs on a Tauri async command, never the UI thread.
//! An empty endpoint means no network at all. Queued entries are
//! replayed by `flush_pending_feedback` and by each new submit, so a
//! backlog drains without manual help. A pending file that cannot be
//! parsed is moved aside intact instead of being overwritten.

use crate::core::library::Library;
use crate::core::settings::{platform_config_dir, AppSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// Outcome of one `flush_pending_feedback` pass.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackFlushResult {
    /// Entries handed to the network during this pass.
    pub attempted: usize,
    /// Entries accepted by the endpoint during this pass.
    pub posted: usize,
    /// Entries still in the queue when the pass ended.
    pub remaining: usize,
}

fn append_json_line(path: &Path, value: &Value) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let line = serde_json::to_string(value).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

/// Serializes queue read-modify-write cycles within this process.
/// Held only for short file sections, never across a network call.
static PENDING_LOCK: Mutex<()> = Mutex::new(());

/// Counter making every temp file name unique within the process.
static PENDING_COUNTER: AtomicU64 = AtomicU64::new(0);

fn lock_pending() -> MutexGuard<'static, ()> {
    match PENDING_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn unique_suffix() -> String {
    let counter = PENDING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{counter}-{nanos}", std::process::id())
}

/// Write text atomically: sibling temp file, flush to disk, rename
/// over the target. A crash mid-write leaves the previous file
/// intact rather than a torn one.
fn write_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp-{}", unique_suffix()));
    let write_result = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        e.to_string()
    })
}

fn write_pending_entries(path: &Path, entries: &[Value]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&Value::Array(entries.to_vec()))
        .map_err(|e| e.to_string())?;
    write_text_atomic(path, &text)
}

/// Move an unreadable pending file aside intact and return the new
/// path, so its contents survive for inspection instead of being
/// replaced by an empty queue.
fn quarantine_pending(path: &Path) -> Result<PathBuf, String> {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for _ in 0..100 {
        let candidate =
            path.with_file_name(format!("{file_name}.corrupt-{}", unique_suffix()));
        if candidate.exists() {
            continue;
        }
        match std::fs::rename(path, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => match std::fs::copy(path, &candidate) {
                Ok(_) => return Ok(candidate),
                Err(_) => return Err(e.to_string()),
            },
        }
    }
    Err("quarantine name collision".to_string())
}

/// Read the pending queue. A missing or blank file is an empty
/// queue; a file holding invalid JSON, or JSON that is not an
/// array, is quarantined intact and reads as an empty queue.
fn read_pending_entries(path: &Path) -> Result<Vec<Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(entries)) => Ok(entries),
        Ok(_) => {
            quarantine_pending(path)?;
            Ok(Vec::new())
        }
        Err(_) => {
            quarantine_pending(path)?;
            Ok(Vec::new())
        }
    }
}

/// The payload carried by one queue entry: the `payload` field of
/// a wrapped entry, or the entry itself for a bare object.
fn entry_payload(entry: &Value) -> Option<Value> {
    let object = entry.as_object()?;
    match object.get("payload") {
        Some(payload) => Some(payload.clone()),
        None => Some(entry.clone()),
    }
}

fn resolve_endpoint(endpoint_override: Option<String>) -> Option<String> {
    endpoint_override
        .filter(|e| !e.trim().is_empty())
        .or_else(|| {
            AppSettings::load(&platform_config_dir())
                .feedback_endpoint
                .filter(|e| !e.trim().is_empty())
        })
}

struct PruneOutcome {
    attempted: usize,
    posted_payloads: Vec<Value>,
    remaining: usize,
}

/// Post every payload-bearing entry in `snapshot`, then remove the
/// accepted ones from the queue file. Removal re-reads the file
/// under the lock and drops one matching occurrence per accepted
/// payload, so entries added meanwhile stay queued.
async fn post_and_prune_pending(
    root: &Path,
    endpoint: &str,
    snapshot: &[Value],
) -> Result<PruneOutcome, String> {
    let pending_path = root.join("feedback_pending.json");
    let mut attempted = 0usize;
    let mut posted_payloads: Vec<Value> = Vec::new();
    for entry in snapshot {
        let Some(payload) = entry_payload(entry) else {
            continue;
        };
        attempted += 1;
        if post_json(endpoint, &payload).await {
            posted_payloads.push(payload);
        }
    }
    if posted_payloads.is_empty() {
        let remaining = {
            let _guard = lock_pending();
            read_pending_entries(&pending_path)?.len()
        };
        return Ok(PruneOutcome {
            attempted,
            posted_payloads,
            remaining,
        });
    }
    let remaining = {
        let _guard = lock_pending();
        let mut current = read_pending_entries(&pending_path)?;
        for payload in &posted_payloads {
            if let Some(pos) = current
                .iter()
                .position(|entry| entry_payload(entry).as_ref() == Some(payload))
            {
                current.remove(pos);
            }
        }
        write_pending_entries(&pending_path, &current)?;
        current.len()
    };
    Ok(PruneOutcome {
        attempted,
        posted_payloads,
        remaining,
    })
}

/// Replay the pending queue against the configured endpoint.
/// Entries the endpoint accepts are removed from the queue;
/// the rest stay queued for a later pass. With no endpoint
/// configured nothing is posted and the queue is left as-is.
/// A corrupt pending file is quarantined intact (see
/// `read_pending_entries`) and counts as an empty queue.
pub async fn flush_pending_feedback(
    root: &Path,
    endpoint_override: Option<String>,
) -> Result<FeedbackFlushResult, String> {
    let pending_path = root.join("feedback_pending.json");
    let snapshot = {
        let _guard = lock_pending();
        read_pending_entries(&pending_path)?
    };
    if snapshot.is_empty() {
        return Ok(FeedbackFlushResult {
            attempted: 0,
            posted: 0,
            remaining: 0,
        });
    }
    let Some(endpoint) = resolve_endpoint(endpoint_override) else {
        return Ok(FeedbackFlushResult {
            attempted: 0,
            posted: 0,
            remaining: snapshot.len(),
        });
    };
    let outcome = post_and_prune_pending(root, &endpoint, &snapshot).await?;
    Ok(FeedbackFlushResult {
        attempted: outcome.attempted,
        posted: outcome.posted_payloads.len(),
        remaining: outcome.remaining,
    })
}

fn read_json(path: &Path, default: Value) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(default)
}

/// Save one entry locally, log it in the catalog, queue it, then POST
/// (when an endpoint is configured). Submitting also replays entries
/// queued by earlier submits. A network failure never loses the new
/// entry. When both the local log write and the queue write fail,
/// this returns an error instead of reporting success.
/// `endpoint_override` comes from settings.json (empty = off).
pub async fn submit_feedback(
    lib: &Library,
    payload: &FeedbackPayload,
    endpoint_override: Option<String>,
    form_url: Option<String>,
) -> Result<FeedbackResult, String> {
    let root = lib.root();
    let value = serde_json::to_value(payload).map_err(|e| e.to_string())?;

    // 1. Save locally FIRST.
    let saved_result = append_json_line(&root.join("feedback.jsonl"), &value);
    let saved = saved_result.is_ok();

    // 2. Queue for re-sending, with a mirror flag recording the local write.
    let pending_path = root.join("feedback_pending.json");
    let new_entry = serde_json::json!({"payload": value.clone(), "mirrored": saved});
    let (queued, snapshot, queue_error) = {
        let _guard = lock_pending();
        match read_pending_entries(&pending_path) {
            Ok(mut entries) => {
                entries.push(new_entry.clone());
                match write_pending_entries(&pending_path, &entries) {
                    Ok(()) => (true, entries, None),
                    Err(e) => (false, entries, Some(e)),
                }
            }
            Err(e) => (false, vec![new_entry.clone()], Some(e)),
        }
    };

    if !saved && !queued {
        let save_detail = saved_result.err().unwrap_or_default();
        let queue_detail = queue_error.unwrap_or_default();
        return Err(format!(
            "خطا در ذخیره بازخورد: {save_detail} / {queue_detail}"
        ));
    }

    // 3. Post the whole queue (when configured), oldest first.
    let Some(endpoint) = resolve_endpoint(endpoint_override) else {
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

    let (posted, queued) = match post_and_prune_pending(root, &endpoint, &snapshot).await {
        Ok(outcome) => {
            let posted_new = outcome.posted_payloads.iter().any(|p| p == &value);
            (posted_new, if posted_new { false } else { queued })
        }
        Err(_) => (false, queued),
    };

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
    let text = serde_json::to_string_pretty(draft).map_err(|e| e.to_string())?;
    write_text_atomic(&root.join("feedback_draft.json"), &text)
}

pub fn clear_draft(root: &Path) {
    let _ = std::fs::remove_file(root.join("feedback_draft.json"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    fn temp_library(label: &str) -> (PathBuf, Library) {
        let base: PathBuf = std::env::temp_dir().join(format!(
            "darspack-feedbacktest-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        let conn = lib.connect().unwrap();
        drop(conn);
        (base, lib)
    }

    fn sample_payload(message: &str) -> FeedbackPayload {
        FeedbackPayload {
            app: "DarsPack".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            rating: Some(5),
            category: "پیشنهاد".to_string(),
            message: message.to_string(),
            contact: String::new(),
            sent_at: "2026-12-12T00:00:00".to_string(),
        }
    }

    fn pending_entries(root: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(root.join("feedback_pending.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap().as_array().unwrap().clone()
    }

    fn quarantined_contents(root: &Path) -> Vec<String> {
        let mut contents: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("feedback_pending.json.corrupt-") {
                contents.push(std::fs::read_to_string(entry.path()).unwrap());
            }
            assert!(!name.contains(".tmp-"), "temp queue file left behind: {name}");
        }
        contents.sort();
        contents
    }

    /// Tiny loopback HTTP responder: accepts `expected` requests and
    /// answers 200 to each. Returns the endpoint URL and the thread.
    fn spawn_ok_server(expected: usize) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            for _ in 0..expected {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                    }
                    Err(_) => break,
                }
            }
        });
        (format!("http://127.0.0.1:{port}/hook"), handle)
    }

    fn closed_port_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        format!("http://127.0.0.1:{port}/hook")
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn feedback_saves_locally_without_a_network() {
        let base: PathBuf = std::env::temp_dir().join(format!(
            "darspack-feedbacktest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        // ensure the library folder exists (as the app does on boot)
        let _conn = lib.connect().unwrap();
        drop(_conn);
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
            .block_on(submit_feedback(&lib, &payload, Some(String::new()), None))
            .unwrap();
        assert!(result.saved_locally);
        assert!(!result.posted);
        assert!(lib.root().join("feedback.jsonl").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_pending_file_is_quarantined_intact_on_submit() {
        let (base, lib) = temp_library("corrupt-submit");
        let root = lib.root().to_path_buf();
        std::fs::write(root.join("feedback_pending.json"), "{ broken json").unwrap();
        let payload = sample_payload("پیام تازه");
        let url = closed_port_url();
        let result = runtime()
            .block_on(submit_feedback(&lib, &payload, Some(url), None))
            .unwrap();
        assert!(result.saved_locally);
        assert!(result.queued);
        assert!(!result.posted);
        // The broken bytes survive in a quarantine sibling file.
        assert_eq!(quarantined_contents(&root), vec!["{ broken json".to_string()]);
        // The live queue holds a valid array with the new entry.
        let entries = pending_entries(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]["payload"]["message"],
            serde_json::json!("پیام تازه")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_pending_file_is_quarantined_intact_on_flush() {
        let (base, lib) = temp_library("corrupt-flush");
        let root = lib.root().to_path_buf();
        std::fs::write(root.join("feedback_pending.json"), "{\"not\": \"an array\"}").unwrap();
        let result = runtime().block_on(flush_pending_feedback(&root, None)).unwrap();
        assert_eq!(result.attempted, 0);
        assert_eq!(result.posted, 0);
        assert_eq!(result.remaining, 0);
        assert_eq!(
            quarantined_contents(&root),
            vec!["{\"not\": \"an array\"}".to_string()]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn flush_posts_pending_entries_and_empties_the_queue() {
        let (base, lib) = temp_library("flush-ok");
        let root = lib.root().to_path_buf();
        let first = serde_json::to_value(sample_payload("یک")).unwrap();
        let second = serde_json::to_value(sample_payload("دو")).unwrap();
        let seeded = serde_json::json!([
            {"payload": first, "mirrored": true},
            {"payload": second, "mirrored": true}
        ]);
        std::fs::write(
            root.join("feedback_pending.json"),
            serde_json::to_string_pretty(&seeded).unwrap(),
        )
        .unwrap();
        let (url, server) = spawn_ok_server(2);
        let result = runtime()
            .block_on(flush_pending_feedback(&root, Some(url)))
            .unwrap();
        assert_eq!(result.attempted, 2);
        assert_eq!(result.posted, 2);
        assert_eq!(result.remaining, 0);
        assert!(pending_entries(&root).is_empty());
        let _ = quarantined_contents(&root);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn flush_keeps_entries_when_posting_fails() {
        let (base, lib) = temp_library("flush-fails");
        let root = lib.root().to_path_buf();
        let value = serde_json::to_value(sample_payload("بماند")).unwrap();
        let seeded = serde_json::json!([{"payload": value, "mirrored": true}]);
        std::fs::write(
            root.join("feedback_pending.json"),
            serde_json::to_string_pretty(&seeded).unwrap(),
        )
        .unwrap();
        let result = runtime()
            .block_on(flush_pending_feedback(&root, Some(closed_port_url())))
            .unwrap();
        assert_eq!(result.attempted, 1);
        assert_eq!(result.posted, 0);
        assert_eq!(result.remaining, 1);
        assert_eq!(pending_entries(&root).len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn submit_replays_older_pending_entries() {
        let (base, lib) = temp_library("submit-flushes");
        let root = lib.root().to_path_buf();
        let older = serde_json::to_value(sample_payload("قدیمی")).unwrap();
        let seeded = serde_json::json!([{"payload": older, "mirrored": true}]);
        std::fs::write(
            root.join("feedback_pending.json"),
            serde_json::to_string_pretty(&seeded).unwrap(),
        )
        .unwrap();
        let (url, server) = spawn_ok_server(2);
        let payload = sample_payload("تازه");
        let result = runtime()
            .block_on(submit_feedback(&lib, &payload, Some(url), None))
            .unwrap();
        assert!(result.saved_locally);
        assert!(result.posted);
        assert!(!result.queued);
        assert!(pending_entries(&root).is_empty());
        let _ = quarantined_contents(&root);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn submit_errors_when_log_and_queue_writes_both_fail() {
        let base: PathBuf = std::env::temp_dir().join(format!(
            "darspack-feedbacktest-bothfail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // The library root is a regular file: the log append and the
        // queue write both fail underneath it.
        let root_file = base.join("not-a-folder");
        std::fs::write(&root_file, "x").unwrap();
        let lib = Library::new(root_file);
        let payload = sample_payload("گم نشود");
        let result =
            runtime().block_on(submit_feedback(&lib, &payload, Some(String::new()), None));
        assert!(result.is_err(), "expected an error, got: {result:?}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
