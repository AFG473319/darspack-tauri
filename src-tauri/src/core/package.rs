//! Portable learning packages (بسته‌ی درس‌پک) and full-library backup.
//!
//! Port of the Python app's `core/manifest.py` + `core/backup.py`. A
//! package is a plain ZIP: `manifest.json` (machine list), `files/…`
//! (the files), `index.html` (Persian RTL list for any browser). A
//! backup is the same package with stored names preserved, plus a
//! `catalog.db` snapshot and a restore guide — so a backup verifies as
//! a package too. `verify` re-hashes every member and reports exactly
//! what is missing or changed; it never repairs anything.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::db;
use super::library::{
    is_plain_stored_name, next_free_file_id, ImportReport, ImportSuggestion, Library,
    SkippedDuplicate,
};
use super::normalize::match_key;

pub const FORMAT: &str = "darspack-package";
pub const VERSION: i64 = 1;

const KNOWN_EXTRA_MEMBERS: [&str; 2] = ["catalog.db", "RESTORE-راهنما.txt"];
const MAX_MANIFEST_BYTES: u64 = 10 * 1024 * 1024;
const MAX_CATALOG_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FEEDBACK_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RESTORED_MEMBER_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const FEEDBACK_MEMBER_NAMES: [&str; 3] = [
    "feedback.jsonl",
    "feedback_pending.json",
    "feedback_draft.json",
];
const BLOCKED_PACKAGE_EXTS: &[&str] = &[
    ".exe", ".dll", ".sys", ".drv", ".com", ".scr", ".cpl", ".ocx", ".bat", ".cmd", ".ps1",
    ".psm1", ".psd1", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".hta", ".msi", ".msp",
    ".msm", ".apk", ".appx", ".appxbundle", ".msix", ".msixbundle", ".gadget", ".jar", ".py",
    ".pyw", ".pyc", ".sh", ".bash", ".zsh", ".pl", ".rb", ".php", ".reg", ".inf", ".lnk",
    ".pif", ".application", ".scf", ".sct",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub name: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub chapter: Option<i64>,
    #[serde(default)]
    pub lesson: Option<i64>,
    #[serde(default)]
    pub school_year: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
struct Manifest {
    format: String,
    version: i64,
    created: String,
    files: Vec<ManifestEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportInfo {
    pub path: String,
    pub count: usize,
    pub manifest_sha256: String,
    pub missing: Vec<String>,
    pub missing_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub problems: Vec<String>,
}

fn err_text(e: impl std::fmt::Display) -> String {
    format!("خطا در بسته: {e}")
}

fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn unique_temp_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{n}-{nanos}", std::process::id())
}

fn is_safe_files_member(name: &str) -> bool {
    name.strip_prefix("files/")
        .map_or(false, is_plain_stored_name)
}

fn is_known_extra_member(name: &str) -> bool {
    KNOWN_EXTRA_MEMBERS.contains(&name)
        || FEEDBACK_MEMBER_NAMES.contains(&name)
        || name
            .strip_prefix("files/.trash/")
            .map_or(false, is_plain_stored_name)
        || name
            .strip_prefix("files/.trash_meta/")
            .map_or(false, is_plain_stored_name)
}

fn has_blocked_extension(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']).to_lowercase();
    match trimmed.rfind('.') {
        Some(dot) if dot > 0 => BLOCKED_PACKAGE_EXTS.contains(&&trimmed[dot..]),
        _ => false,
    }
}

/// Extension for a generated stored name. Only a plain alphanumeric
/// suffix survives, so a crafted original name cannot smuggle path
/// separators into the stored name.
fn sanitized_extension(original_name: &str) -> String {
    match original_name.rfind('.') {
        Some(dot) if dot > 0 => {
            let ext = &original_name[dot + 1..];
            if !ext.is_empty()
                && ext.len() <= 32
                && ext.chars().all(|c| c.is_alphanumeric())
            {
                format!(".{ext}")
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// Copy at most `cap` bytes; a longer stream is an error, and the
/// over-cap chunk is never written.
fn copy_capped<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cap: u64,
) -> Result<u64, String> {
    let mut limited = reader.take(cap.saturating_add(1));
    let mut total: u64 = 0;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = limited.read(&mut buffer).map_err(err_text)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > cap {
            return Err(err_text("عضو بسته از اندازه‌ی مجاز بزرگ‌تر است"));
        }
        writer.write_all(&buffer[..read]).map_err(err_text)?;
    }
    Ok(total)
}

/// Hash and write at most `cap` bytes; a longer stream is an error.
fn extract_member_capped<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    cap: u64,
) -> Result<(String, u64), String> {
    let mut limited = reader.take(cap.saturating_add(1));
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = limited.read(&mut buffer).map_err(err_text)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > cap {
            return Err(err_text("عضو بسته از اندازه‌ی مجاز بزرگ‌تر است"));
        }
        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read]).map_err(err_text)?;
    }
    let digest = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((digest, total))
}

/// Turn a filename into a safe ZIP member name (Persian kept):
/// runs of `\/:*?"<>|` and control chars become a single `_`.
pub fn safe_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_was_unsafe = false;
    for ch in name.chars() {
        let unsafe_ch = matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\r' | '\n');
        if unsafe_ch {
            if !last_was_unsafe {
                out.push('_');
            }
            last_was_unsafe = true;
        } else {
            out.push(ch);
            last_was_unsafe = false;
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed
    }
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Small RTL HTML table so any browser can list the package contents.
pub fn make_index_html(manifest: &Manifest) -> String {
    let mut rows = String::new();
    for e in &manifest.files {
        let chapter = match e.chapter {
            Some(c) if (1..=40).contains(&c) => format!("فصل {c}"),
            _ => "—".to_string(),
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            html_escape(&e.name),
            html_escape(e.subject.as_deref().unwrap_or("—")),
            html_escape(&chapter),
            html_escape(e.kind.as_deref().unwrap_or("—")),
        ));
    }
    format!(
        "<!doctype html>\n<html lang=\"fa\" dir=\"rtl\"><head><meta charset=\"utf-8\">\n<title>درس‌پک — فهرست بسته</title>\n<style>\n body {{ font-family: Tahoma, sans-serif; direction: rtl; margin: 2rem; }}\n table {{ border-collapse: collapse; width: 100%; }}\n td, th {{ border: 1px solid #ccc; padding: 0.4rem 0.6rem; text-align: right; }}\n</style></head><body>\n<h1>درس‌پک</h1>\n<p>{} فایل — ساخته‌شده در {}</p>\n<table><tr><th>نام فایل</th><th>درس</th><th>فصل</th><th>نوع</th></tr>\n{}</table></body></html>",
        manifest.files.len(),
        html_escape(&manifest.created),
        rows
    )
}

#[derive(Clone)]
struct FetchRow {
    id: i64,
    entry: ManifestEntry,
    stored_name: String,
}

/// Manifest entries for `file_ids`, in the order given.
fn fetch_entries(
    conn: &Connection,
    file_ids: &[i64],
) -> Result<Vec<FetchRow>, String> {
    if file_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = file_ids
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT f.id, f.original_name, f.sha256, f.size_bytes, s.name, \
         f.chapter, f.lesson, f.school_year, f.kind, f.stored_name \
         FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
         WHERE f.id IN ({placeholders})"
    );
    let mut stmt = conn.prepare(&sql).map_err(err_text)?;
    let param_list: Vec<rusqlite::types::Value> =
        file_ids.iter().map(|id| rusqlite::types::Value::Integer(*id)).collect();
    let rows = stmt
        .query_map(rusqlite::params_from_iter(param_list.iter()), |r| {
            let row_id: i64 = r.get(0)?;
            Ok((
                row_id,
                FetchRow {
                    id: row_id,
                    entry: ManifestEntry {
                        name: r.get(1)?,
                        sha256: r.get(2)?,
                        size: r.get(3)?,
                        subject: r.get(4)?,
                        chapter: r.get(5)?,
                        lesson: r.get(6)?,
                        school_year: r.get(7)?,
                        kind: r.get(8)?,
                        tags: Vec::new(),
                        path: String::new(),
                    },
                    stored_name: r.get(9)?,
                },
            ))
        })
        .map_err(err_text)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err_text)?;
    drop(stmt);

    let by_id: std::collections::HashMap<i64, FetchRow> =
        rows.into_iter().map(|(id, row)| (id, row)).collect();

    // Tags per file (small IN queries would also do; one pass is fine).
    let mut tag_map: std::collections::HashMap<i64, Vec<String>> =
        std::collections::HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT ft.file_id, t.name FROM tags t \
                 JOIN file_tags ft ON ft.tag_id = t.id ORDER BY t.name",
            )
            .map_err(err_text)?;
        let tag_rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        for (file_id, tag) in tag_rows {
            tag_map.entry(file_id).or_default().push(tag);
        }
    }

    let mut out = Vec::new();
    for id in file_ids {
        let mut row = by_id
            .get(id)
            .cloned()
            .ok_or_else(|| format!("فایل پیدا نشد: {id}"))?;
        row.entry.tags = tag_map.get(id).cloned().unwrap_or_default();
        out.push(row);
    }
    Ok(out)
}

enum ExtraSource {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// Write a درس‌پک ZIP for the given catalog ids, staged atomically next
/// to the destination. With `stored_names` (the backup path), members
/// keep the catalog's internal names (`files/000001.pdf`); otherwise
/// they are filed under friendly `NNN - name` labels. With
/// `skip_missing`, catalogued files gone from disk are left out
/// of the manifest and reported in `ExportInfo.missing`, instead
/// of aborting the export. The manifest always hashes the bytes
/// actually written, and a plain export never rewrites catalog
/// rows (hash syncing is reserved for the backup snapshot).
pub fn export_package(
    conn: &Connection,
    files_dir: &Path,
    file_ids: &[i64],
    out_path: &Path,
    stored_names: bool,
    skip_missing: bool,
) -> Result<ExportInfo, String> {
    export_with_extras(
        conn,
        files_dir,
        file_ids,
        out_path,
        stored_names,
        skip_missing,
        &[],
        false,
    )
}

fn export_with_extras(
    conn: &Connection,
    files_dir: &Path,
    file_ids: &[i64],
    out_path: &Path,
    stored_names: bool,
    skip_missing: bool,
    extras: &[(String, ExtraSource)],
    sync_catalog_hashes: bool,
) -> Result<ExportInfo, String> {
    let entries = fetch_entries(conn, file_ids)?;
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(err_text)?;
    }
    let stem = out_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "package".to_string());
    let tmp_path = out_path.with_file_name(format!(".{stem}.tmp-{}.zip", unique_temp_suffix()));

    let write_result = (|| -> Result<(Vec<u8>, Vec<String>, usize), String> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(err_text)?;
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut manifest = Manifest {
            format: FORMAT.to_string(),
            version: VERSION,
            created: now_iso(),
            files: Vec::new(),
        };
        let mut missing: Vec<String> = Vec::new();
        let mut kept = 0usize;

        for row in entries {
            if !is_plain_stored_name(&row.stored_name) {
                if skip_missing && row.stored_name.is_empty() {
                    missing.push(row.entry.name.clone());
                    continue;
                }
                return Err(err_text(format!(
                    "نام ذخیره‌شده ناامن است: {} ({})",
                    row.stored_name, row.entry.name
                )));
            }
            let src = files_dir.join(&row.stored_name);
            if !src.is_file() {
                if skip_missing {
                    missing.push(row.entry.name.clone());
                    continue;
                }
                return Err(format!(
                    "فایل روی دیسک نیست: {} ({})",
                    src.to_string_lossy(),
                    row.entry.name
                ));
            }
            kept += 1;
            let arc = if stored_names {
                format!("files/{}", row.stored_name)
            } else {
                format!("files/{kept:03} - {}", safe_name(&row.entry.name))
            };
            writer.start_file(&arc, options).map_err(err_text)?;
            let mut src_file = std::fs::File::open(&src).map_err(err_text)?;
            // Hash the bytes actually written, so the manifest is
            // truthful even when the on-disk file drifted from the
            // catalog values.
            let mut hasher = Sha256::new();
            let mut written: u64 = 0;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = src_file.read(&mut buffer).map_err(|e| err_text(e))?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                writer
                    .write_all(&buffer[..read])
                    .map_err(|e| err_text(e))?;
                written += read as u64;
            }
            let row_id = row.id;
            let mut entry = row.entry;
            entry.path = arc;
            entry.sha256 = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            entry.size = i64::try_from(written).unwrap_or(i64::MAX);
            if sync_catalog_hashes {
                conn.execute(
                    "UPDATE files SET sha256 = ?1, size_bytes = ?2 WHERE id = ?3",
                    params![entry.sha256, entry.size, row_id],
                )
                .map_err(err_text)?;
            }
            manifest.files.push(entry);
        }

        let manifest_bytes =
            serde_json::to_string_pretty(&manifest).map_err(err_text)?;
        writer
            .start_file("manifest.json", options)
            .map_err(err_text)?;
        writer.write_all(manifest_bytes.as_bytes()).map_err(err_text)?;
        writer
            .start_file("index.html", options)
            .map_err(err_text)?;
        writer
            .write_all(make_index_html(&manifest).as_bytes())
            .map_err(err_text)?;

        if sync_catalog_hashes {
            // Flush snapshot updates into the main catalog file before
            // it is copied as a member below.
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(err_text)?;
        }
        for (arc_name, source) in extras {
            writer.start_file(arc_name, options).map_err(err_text)?;
            match source {
                ExtraSource::Bytes(bytes) => writer.write_all(bytes).map_err(err_text)?,
                ExtraSource::File(path) => {
                    let mut extra_file =
                        std::fs::File::open(path).map_err(err_text)?;
                    std::io::copy(&mut extra_file, &mut writer).map_err(err_text)?;
                }
            };
        }

        writer.finish().map_err(err_text)?;
        Ok((manifest_bytes.into_bytes(), missing, manifest.files.len()))
    })();

    let (manifest_bytes, missing, count) = match write_result {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
    };
    if let Err(e) = std::fs::rename(&tmp_path, out_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err_text(e));
    }
    Ok(ExportInfo {
        path: out_path.to_string_lossy().into_owned(),
        count,
        manifest_sha256: sha256_hex(&manifest_bytes),
        missing_count: missing.len(),
        missing,
    })
}

fn member_names(archive: &mut zip::ZipArchive<std::fs::File>) -> Vec<String> {
    let mut names = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            names.push(entry.name().to_string());
        }
    }
    names
}

/// Check a package against its manifest: missing / size / SHA-256.
/// Messages mirror the Python app's verify wording.
pub fn verify_package(zip_path: &Path) -> VerifyReport {
    let invalid = || VerifyReport {
        ok: false,
        problems: vec!["فایل بسته معتبر نیست یا باز نشد".to_string()],
    };
    let file = match std::fs::File::open(zip_path) {
        Ok(f) => f,
        Err(_) => return invalid(),
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(a) => a,
        Err(_) => return invalid(),
    };
    let names = member_names(&mut archive);
    let name_set: HashSet<String> = names.iter().cloned().collect();

    // Manifest payload + protective size guard, like the Python app.
    let manifest_value: serde_json::Value = {
        let mut entry = match archive.by_name("manifest.json") {
            Ok(e) => e,
            Err(_) => {
                return VerifyReport {
                    ok: false,
                    problems: vec![
                        "manifest.json در بسته نیست — بسته معتبر نیست".to_string()
                    ],
                }
            }
        };
        if entry.size() > MAX_MANIFEST_BYTES {
            return VerifyReport {
                ok: false,
                problems: vec!["manifest.json غیرعادی بزرگ است — بسته معتبر نیست".to_string()],
            };
        }
        let mut bytes = Vec::new();
        if entry.read_to_end(&mut bytes).is_err() {
            return VerifyReport {
                ok: false,
                problems: vec!["manifest.json مخدوش است — بسته معتبر نیست".to_string()],
            };
        }
        match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                return VerifyReport {
                    ok: false,
                    problems: vec!["manifest.json مخدوش است — بسته معتبر نیست".to_string()],
                }
            }
        }
    };

    if !manifest_value.is_object() {
        return VerifyReport {
            ok: false,
            problems: vec!["ساختار manifest.json معتبر نیست".to_string()],
        };
    }
    if manifest_value.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return VerifyReport {
            ok: false,
            problems: vec!["این فایل یک بسته‌ی معتبر درس‌پک نیست".to_string()],
        };
    }
    let Some(files) = manifest_value.get("files").and_then(|f| f.as_array()) else {
        return VerifyReport {
            ok: false,
            problems: vec!["فهرست فایل‌ها در manifest.json معتبر نیست".to_string()],
        };
    };

    let mut problems: Vec<String> = Vec::new();
    let mut listed: HashSet<String> = HashSet::new();
    for entry in files {
        if !entry.is_object() {
            problems.push("رکورد نامعتبر در فهرست بسته".to_string());
            continue;
        }
        let arc_opt = entry.get("path").and_then(|p| p.as_str());
        let name = entry
            .get("name")
            .and_then(|n| n.as_str())
            .or(arc_opt)
            .unwrap_or("؟")
            .to_string();
        let Some(arc) = arc_opt else {
            problems.push(format!("گم‌شده: {name} (None)"));
            continue;
        };
        listed.insert(arc.to_string());
        if !is_safe_files_member(arc) {
            problems.push(format!("نام مسیر ناامن است: {name} ({arc})"));
            continue;
        }
        if !name_set.contains(arc) {
            problems.push(format!("گم‌شده: {name} ({arc})"));
            continue;
        }

        let member_size = archive
            .by_name(arc)
            .map(|f| f.size() as i64)
            .unwrap_or(-1);
        let expected_size = entry.get("size").and_then(|s| s.as_i64());
        if expected_size != Some(member_size) {
            problems.push(format!("اندازه‌ی فایل متفاوت است: {name}"));
            continue;
        }

        let digest_result = (|| -> Result<String, String> {
            let mut member = archive
                .by_name(arc)
                .map_err(|e| e.to_string())?;
            let mut hasher = Sha256::new();
            let mut buffer = [0u8; 64 * 1024];
            let cap = u64::try_from(expected_size.unwrap_or(0)).unwrap_or(0);
            let mut limited = member.take(cap.saturating_add(1));
            let mut total: u64 = 0;
            loop {
                let read = limited.read(&mut buffer).map_err(|e| e.to_string())?;
                if read == 0 {
                    break;
                }
                total += read as u64;
                if total > cap {
                    return Err("over-cap".to_string());
                }
                hasher.update(&buffer[..read]);
            }
            Ok(hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect())
        })();
        match digest_result {
            Err(_) => problems.push(format!("خراب یا ناخوانا: {name}")),
            Ok(digest) => {
                let expected = entry
                    .get("sha256")
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                if digest != expected {
                    problems.push(format!("خراب یا تغییرکرده: {name}"));
                }
            }
        }
    }

    let mut extras: Vec<String> = names
        .into_iter()
        .filter(|n| {
            !listed.contains(n)
                && n != "manifest.json"
                && n != "index.html"
                && !is_known_extra_member(n)
        })
        .collect();
    extras.sort();
    for extra in extras {
        problems.push(format!("فایل اضافه در بسته: {extra}"));
    }

    VerifyReport {
        ok: problems.is_empty(),
        problems,
    }
}

/// Parse a package's manifest entries (tolerant reader for import).
fn read_manifest_entries(zip_path: &Path) -> Result<Vec<ManifestEntry>, String> {
    let file = std::fs::File::open(zip_path).map_err(err_text)?;
    let mut archive = zip::ZipArchive::new(file).map_err(err_text)?;
    let mut entry = archive
        .by_name("manifest.json")
        .map_err(|_| "manifest.json در بسته نیست".to_string())?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return Err("manifest.json غیرعادی بزرگ است — بسته معتبر نیست".to_string());
    }
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).map_err(err_text)?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "manifest.json مخدوش است".to_string())?;
    if value.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err("این فایل یک بسته‌ی معتبر درس‌پک نیست".to_string());
    }
    let Some(files) = value.get("files").and_then(|f| f.as_array()) else {
        return Err("فهرست فایل‌ها در manifest.json معتبر نیست".to_string());
    };

    let clean_number = |v: Option<&serde_json::Value>| -> Option<i64> {
        let v = v?;
        let n = v.as_i64().or_else(|| {
            v.as_f64().and_then(|f| {
                if f.fract() == 0.0 && f >= 1.0 && f <= 40.0 {
                    Some(f as i64)
                } else {
                    None
                }
            })
        })?;
        if (1..=40).contains(&n) {
            Some(n)
        } else {
            None
        }
    };

    let mut out = Vec::new();
    for item in files {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let tags = obj
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|t| {
                        t.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| t.to_string())
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(ManifestEntry {
            name: name.to_string(),
            sha256: obj
                .get("sha256")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string(),
            size: obj.get("size").and_then(|s| s.as_i64()).unwrap_or(0),
            subject: obj
                .get("subject")
                .and_then(|s| s.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            chapter: clean_number(obj.get("chapter")),
            lesson: clean_number(obj.get("lesson")),
            school_year: obj
                .get("school_year")
                .and_then(|s| s.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            kind: obj.get("kind").and_then(|k| k.as_str()).map(str::to_string),
            tags,
            path: obj
                .get("path")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(out)
}

/// Import a درس‌پک package: members are extracted, hashed and
/// dedup-checked, then stored like a normal import. Manifest
/// chapter/lesson/kind/school_year are applied; subject and tags come
/// back only as pre-fill for the classification review (never stored).
/// Members are read by name into a fresh temp file in `files_dir`;
/// no tree is walked. Blocked extensions, oversized members and
/// other rejected members are reported in `report.failed`.
pub fn import_package(
    conn: &mut Connection,
    files_dir: &Path,
    zip_path: &Path,
    detect: bool,
) -> Result<ImportReport, String> {
    let entries = read_manifest_entries(zip_path)?;
    let file = std::fs::File::open(zip_path).map_err(err_text)?;
    let mut archive = zip::ZipArchive::new(file).map_err(err_text)?;

    let active = {
        let mut stmt = conn
            .prepare("SELECT name FROM subjects ORDER BY name")
            .map_err(err_text)?;
        let names = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);
        crate::core::suggest::active_subjects(&names)
    };
    let learned = crate::core::suggest::load_learned_hints(conn).map_err(err_text)?;

    std::fs::create_dir_all(files_dir).map_err(err_text)?;
    let tx = conn.transaction().map_err(err_text)?;
    let mut report = ImportReport::default();
    // Stored files moved in during the transaction. If a later step
    // aborts the whole import, the transaction rolls back and these
    // paths are removed, so no file is left without a catalog row.
    let mut moved_files: Vec<PathBuf> = Vec::new();

    for entry in entries {
        let original_name = entry.name.clone();
        if entry.path.is_empty()
            || entry.size < 0
            || has_blocked_extension(&original_name)
            || has_blocked_extension(&entry.path)
        {
            report.failed.push(original_name);
            continue;
        }
        let declared_size = u64::try_from(entry.size).unwrap_or(u64::MAX);
        let tmp_path = files_dir.join(format!(".imp_pkg_tmp_{}", unique_temp_suffix()));
        let extract_result = (|| -> Result<(String, i64), String> {
            let mut member = archive
                .by_name(&entry.path)
                .map_err(|e| e.to_string())?;
            if member.size() != declared_size {
                return Err(err_text("اندازه‌ی عضو بسته با فهرست نمی‌خواند"));
            }
            let mut out_file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(err_text)?;
            let (digest, written) =
                extract_member_capped(&mut member, &mut out_file, declared_size)?;
            Ok((digest, i64::try_from(written).unwrap_or(i64::MAX)))
        })();
        let (sha, written) = match extract_result {
            Ok(v) => v,
            Err(_) => {
                let _ = std::fs::remove_file(&tmp_path);
                report.failed.push(original_name);
                continue;
            }
        };
        if written != entry.size || sha != entry.sha256 {
            let _ = std::fs::remove_file(&tmp_path);
            report.failed.push(original_name);
            continue;
        }

        let existing: Option<String> = match tx
            .query_row(
                "SELECT original_name FROM files WHERE sha256 = ?1 LIMIT 1",
                params![sha],
                |r| r.get(0),
            )
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                for p in &moved_files {
                    let _ = std::fs::remove_file(p);
                }
                return Err(err_text(e));
            }
        };
        if let Some(duplicate_of) = existing {
            let _ = std::fs::remove_file(&tmp_path);
            if let Err(e) = tx.execute(
                "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![now_iso(), sha, written, original_name],
            ) {
                for p in &moved_files {
                    let _ = std::fs::remove_file(p);
                }
                return Err(err_text(e));
            }
            report.skipped.push(SkippedDuplicate {
                name: original_name,
                duplicate_of,
            });
            continue;
        }

        // Above both the catalog maximum and every numeric file
        // prefix on disk: a plain max(id)+1 can reuse a deleted
        // id whose orphan file still sits at the generated name.
        let id: i64 = match next_free_file_id(&tx, files_dir) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                for p in &moved_files {
                    let _ = std::fs::remove_file(p);
                }
                return Err(e);
            }
        };
        let ext = sanitized_extension(&original_name);
        let stored_name = format!("{id:06}{ext}");
        let stored_path = files_dir.join(&stored_name);
        if stored_path.exists() {
            // Defense in depth: never overwrite a file that
            // appeared at the target after the id was allocated.
            let _ = std::fs::remove_file(&tmp_path);
            report.failed.push(original_name);
            continue;
        }
        if std::fs::rename(&tmp_path, &stored_path).is_err() {
            let _ = std::fs::remove_file(&tmp_path);
            report.failed.push(original_name);
            continue;
        }
        moved_files.push(stored_path);

        let entry_kind = entry
            .kind
            .as_deref()
            .and_then(db::resolve_kind)
            .map(str::to_string);
        // Merge order (like the Python app): manifest values win, then
        // confident content detection, then the filename heuristic.
        let stem = super::suggest::stem_of(&original_name);
        let base = super::suggest::suggest_from_filename(stem, &active, &learned);
        let det = if detect {
            let sample = super::detect::sample_text(&files_dir.join(&stored_name));
            super::detect::detect(&sample, stem, &active)
        } else {
            super::detect::Detection::default()
        };
        let det_chapter = det.chapter.filter(|_| {
            det.field_confidence.get("chapter").copied().unwrap_or(0.0) >= 0.75
        });
        let det_lesson = det.lesson.filter(|_| {
            det.field_confidence.get("lesson").copied().unwrap_or(0.0) >= 0.75
        });
        let det_kind = det.kind.clone().filter(|_| {
            det.field_confidence.get("kind").copied().unwrap_or(0.0) >= 0.65
        });
        let final_chapter = entry.chapter.or(det_chapter).or(base.chapter);
        let final_lesson = entry.lesson.or(det_lesson).or(base.lesson);
        let final_kind = entry_kind
            .clone()
            .or(det_kind)
            .or_else(|| base.kind.clone());
        let (suggestion_subject, suggestion_confidence, suggestion_source) =
            if entry.subject.is_some() {
                (entry.subject.clone(), None, None)
            } else if let Some(ds) = &det.subject {
                let source = if det.source == "content" || det.source == "filename" {
                    Some(det.source.clone())
                } else {
                    None
                };
                let conf = source.as_ref().map(|_| {
                    super::detect::confidence_band(
                        det.field_confidence.get("subject").copied().unwrap_or(0.0),
                    )
                    .to_string()
                });
                (Some(ds.clone()), conf, source)
            } else {
                (base.subject.clone(), None, None)
            };
        let inserted = tx.execute(
            "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
             sha256, imported_at, subject_id, chapter, lesson, school_year, kind, \
             note, available) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9, ?10, ?11, '', 1)",
            params![
                id,
                stored_name,
                original_name,
                match_key(&original_name),
                written,
                sha,
                now_iso(),
                final_chapter,
                final_lesson,
                entry.school_year,
                final_kind,
            ],
        );
        if inserted.is_err() {
            let _ = std::fs::remove_file(files_dir.join(&stored_name));
            report.failed.push(original_name);
            continue;
        }

        report.imported.push(ImportSuggestion {
            file_id: id,
            subject: suggestion_subject,
            chapter: final_chapter,
            lesson: final_lesson,
            kind: final_kind,
            tags: entry.tags.clone(),
            subject_confidence: suggestion_confidence,
            source: suggestion_source,
        });
    }

    if let Err(e) = db::log(&tx, "import_package", &format!("{} files", report.imported.len())) {
        for p in &moved_files {
            let _ = std::fs::remove_file(p);
        }
        return Err(err_text(e));
    }
    if let Err(e) = tx.commit() {
        for p in &moved_files {
            let _ = std::fs::remove_file(p);
        }
        return Err(err_text(e));
    }
    Ok(report)
}

const RESTORE_GUIDE: &str = r#"بازگردانی پشتیبان درس‌پک — راهنما
=================================

این فایل یک پشتیبانِ کامل کتابخانه است:
  - manifest.json + پوشه‌ی files/ + index.html : فایل‌ها و فهرست قابل مرور آن‌ها
  - catalog.db : پایگاه داده (فراداده، درس‌ها، برچسب‌ها، تاریخچه)
  - files/.trash/ و files/.trash_meta/ : فایل‌های حذف‌شده و شناسنامه‌ی آن‌ها
  - feedback.jsonl و feedback_pending.json و feedback_draft.json : بازخوردهای ذخیره‌شده
  - RESTORE-راهنما.txt : همین راهنما

نکته‌ی مهم: نام فایل‌های داخل پوشه‌ی files/ این پشتیبان، همان نام‌های داخلی
کاتالوگ‌اند (مثل 000001.pdf)، نه نام‌های نمایشی. catalog.db داخل پشتیبان به
همین نام‌ها اشاره می‌کند. بنابراین باید catalog.db و کل پوشه‌ی files/ را با هم
جایگزین کنید. اگر فایل‌ها را با نام دیگری کپی کنید، کاتالوگ آنها را نمی‌شناسد.

بازگردانی در برنامه: در تنظیمات «بازیابی پشتیبان» را بزنید، فایل پشتیبان و یک
پوشه‌ی خالی مقصد را انتخاب کنید؛ برنامه کتابخانه را آنجا باز می‌کند.
هیچ‌چیز خودکار پاک نمی‌شود و پوشه‌ی مقصد باید خالی باشد.

هشدار: بسته‌ی پشتیبان را روی همان دیسک نگه ندارید — فلش یا مسیر دیگری بهتر است.
"#;

/// Add the plain-named regular files of one flat folder as extra
/// members. Linked folders are not entered and linked folders are
/// skipped as entries; a link to a regular file is copied as content.
fn push_flat_folder_extras(
    disk_dir: &Path,
    arc_prefix: &str,
    extras: &mut Vec<(String, ExtraSource)>,
) {
    let Ok(md) = std::fs::symlink_metadata(disk_dir) else {
        return;
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return;
    }
    let Ok(read) = std::fs::read_dir(disk_dir) else {
        return;
    };
    let mut entries: Vec<_> = read.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_plain_stored_name(&name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let is_regular = file_type.is_file()
            || (file_type.is_symlink() && entry.path().is_file());
        if !is_regular {
            continue;
        }
        extras.push((
            format!("{arc_prefix}{name}"),
            ExtraSource::File(entry.path()),
        ));
    }
}

/// Write the one-click backup ZIP: a consistent catalog snapshot
/// (`VACUUM INTO`, the WAL-safe copy) taken first, then the package
/// export read *from the snapshot* with stored names preserved, plus
/// the snapshot and the restore guide as extra members. Trash files
/// and their sidecars travel under `files/.trash/` and
/// `files/.trash_meta/`; the feedback files live at the library root
/// (next to `catalog.db`), so they travel as root members. Snapshot
/// rows are synced to the hash and size of the bytes written, so the
/// catalog in the ZIP matches its files even if a file drifted from
/// the catalog before the snapshot.
pub fn backup_library(lib: &Library, out_path: &Path) -> Result<ExportInfo, String> {
    let files_dir = lib.root().join("files");
    let snapshot = std::env::temp_dir().join(format!(
        "darspack-snapshot-{}.db",
        unique_temp_suffix()
    ));
    let _ = std::fs::remove_file(&snapshot);

    let snapshot_result = (|| -> Result<ExportInfo, String> {
        {
            let conn = lib.connect()?;
            let escaped = snapshot.to_string_lossy().replace('\'', "''");
            conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))
                .map_err(err_text)?;
        }
        let snap_conn = db::connect(&snapshot).map_err(err_text)?;
        let ids: Vec<i64> = {
            let mut stmt = snap_conn
                .prepare("SELECT id FROM files ORDER BY id")
                .map_err(err_text)?;
            let collected = stmt
                .query_map([], |r| r.get::<_, i64>(0))
                .map_err(err_text)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(err_text)?;
            collected
        };
        let mut extras = vec![
            ("catalog.db".to_string(), ExtraSource::File(snapshot.clone())),
            (
                "RESTORE-راهنما.txt".to_string(),
                ExtraSource::Bytes(RESTORE_GUIDE.as_bytes().to_vec()),
            ),
        ];
        push_flat_folder_extras(
            &files_dir.join(".trash"),
            "files/.trash/",
            &mut extras,
        );
        push_flat_folder_extras(
            &files_dir.join(".trash_meta"),
            "files/.trash_meta/",
            &mut extras,
        );
        for name in FEEDBACK_MEMBER_NAMES {
            let path = lib.root().join(name);
            if let Ok(md) = std::fs::symlink_metadata(&path) {
                if md.is_file() {
                    extras.push((name.to_string(), ExtraSource::File(path)));
                }
            }
        }
        export_with_extras(
            &snap_conn,
            &files_dir,
            &ids,
            out_path,
            true,
            true,
            &extras,
            true,
        )
    })();

    let _ = std::fs::remove_file(&snapshot);
    let _ = std::fs::remove_file(format!("{}-wal", snapshot.to_string_lossy()));
    let _ = std::fs::remove_file(format!("{}-shm", snapshot.to_string_lossy()));
    snapshot_result
}

/// Restore a backup ZIP into an empty destination folder: verifies the
/// package first, then extracts `catalog.db` + `files/…`. Member names
/// are accepted only in known shapes (`catalog.db`, plain single
/// components under `files/`, trash members, feedback files); any
/// other shape aborts the restore and removes what was extracted.
/// The caller points the app's library setting at the result.
/// Returns how many library files were extracted.
pub fn restore_backup(zip_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    fn cleanup_dest(dest_dir: &Path, dest_existed: bool) {
        if !dest_existed {
            let _ = std::fs::remove_dir_all(dest_dir);
        } else {
            let _ = std::fs::remove_dir_all(dest_dir.join("files"));
            let _ = std::fs::remove_file(dest_dir.join("catalog.db"));
            for name in FEEDBACK_MEMBER_NAMES {
                let _ = std::fs::remove_file(dest_dir.join(name));
            }
        }
    }
    fn unsafe_err(name: &str) -> String {
        format!("مسیر ناامن در بسته: {name}")
    }

    let report = verify_package(zip_path);
    if !report.ok {
        return Err(format!(
            "بسته بررسی نشد: {}",
            report.problems.join("؛ ")
        ));
    }
    let dest_existed = dest_dir.exists();
    if dest_existed {
        let mut entries = std::fs::read_dir(dest_dir).map_err(err_text)?;
        if entries.next().is_some() {
            return Err("پوشه‌ی مقصد خالی نیست".to_string());
        }
    }
    if let Err(e) = std::fs::create_dir_all(dest_dir.join("files")) {
        cleanup_dest(dest_dir, dest_existed);
        return Err(err_text(e));
    }
    let manifest_sizes: HashMap<String, i64> = match read_manifest_entries(zip_path) {
        Ok(entries) => entries
            .into_iter()
            .map(|e| (e.path, e.size))
            .collect(),
        Err(e) => {
            cleanup_dest(dest_dir, dest_existed);
            return Err(e);
        }
    };
    let cap_for = |name: &str| -> u64 {
        manifest_sizes
            .get(name)
            .and_then(|s| u64::try_from(*s).ok())
            .unwrap_or(MAX_RESTORED_MEMBER_BYTES)
    };

    let file = match std::fs::File::open(zip_path) {
        Ok(f) => f,
        Err(e) => {
            cleanup_dest(dest_dir, dest_existed);
            return Err(err_text(e));
        }
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(a) => a,
        Err(e) => {
            cleanup_dest(dest_dir, dest_existed);
            return Err(err_text(e));
        }
    };
    let mut count = 0usize;
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(e) => {
                cleanup_dest(dest_dir, dest_existed);
                return Err(err_text(e));
            }
        };
        let name = entry.name().to_string();
        if name.ends_with('/') {
            match name.as_str() {
                "files/" | "files/.trash/" | "files/.trash_meta/" => continue,
                _ => {
                    cleanup_dest(dest_dir, dest_existed);
                    return Err(unsafe_err(&name));
                }
            }
        }
        if name.contains('\\') || name.contains(':') || name.starts_with('/') {
            cleanup_dest(dest_dir, dest_existed);
            return Err(unsafe_err(&name));
        }
        let (target, cap, is_library_file) =
            if name == "catalog.db" {
                (dest_dir.join("catalog.db"), MAX_CATALOG_BYTES, false)
            } else if name == "manifest.json"
                || name == "index.html"
                || KNOWN_EXTRA_MEMBERS.contains(&name.as_str())
            {
                // manifest.json / index.html / guide are informational.
                continue;
            } else if FEEDBACK_MEMBER_NAMES.contains(&name.as_str()) {
                (dest_dir.join(&name), MAX_FEEDBACK_BYTES, false)
            } else if let Some(rest) = name.strip_prefix("files/.trash/") {
                if !is_plain_stored_name(rest) {
                    cleanup_dest(dest_dir, dest_existed);
                    return Err(unsafe_err(&name));
                }
                (
                    dest_dir.join("files").join(".trash").join(rest),
                    cap_for(&name),
                    false,
                )
            } else if let Some(rest) = name.strip_prefix("files/.trash_meta/") {
                if !is_plain_stored_name(rest) {
                    cleanup_dest(dest_dir, dest_existed);
                    return Err(unsafe_err(&name));
                }
                (
                    dest_dir.join("files").join(".trash_meta").join(rest),
                    cap_for(&name),
                    false,
                )
            } else if let Some(rest) = name.strip_prefix("files/") {
                if rest == ".trash"
                    || rest == ".trash_meta"
                    || !is_plain_stored_name(rest)
                {
                    cleanup_dest(dest_dir, dest_existed);
                    return Err(unsafe_err(&name));
                }
                (
                    dest_dir.join("files").join(rest),
                    cap_for(&name),
                    true,
                )
            } else {
                cleanup_dest(dest_dir, dest_existed);
                return Err(unsafe_err(&name));
            };
        if entry.size() > cap {
            cleanup_dest(dest_dir, dest_existed);
            return Err(err_text("عضو پشتیبان از اندازه‌ی مجاز بزرگ‌تر است"));
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                cleanup_dest(dest_dir, dest_existed);
                return Err(err_text(e));
            }
        }
        let mut out = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(f) => f,
            Err(e) => {
                cleanup_dest(dest_dir, dest_existed);
                return Err(err_text(e));
            }
        };
        if copy_capped(&mut entry, &mut out, cap).is_err() {
            drop(out);
            cleanup_dest(dest_dir, dest_existed);
            return Err("استخراج پشتیبان ناموفق بود".to_string());
        }
        if is_library_file {
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;

    fn setup(label: &str) -> (PathBuf, Library, rusqlite::Connection) {
        let base = std::env::temp_dir().join(format!(
            "darspack-pkgtest-{label}-{}",
            unique_temp_suffix()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        (base, lib, conn)
    }

    fn write_package_zip(
        path: &Path,
        members: &[(String, Vec<u8>)],
        manifest_files: serde_json::Value,
    ) {
        let out = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(out);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in members {
            writer.start_file(name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        let manifest = serde_json::json!({
            "format": FORMAT,
            "version": VERSION,
            "created": now_iso(),
            "files": manifest_files,
        });
        writer.start_file("manifest.json", options).unwrap();
        writer
            .write_all(&serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        writer.start_file("index.html", options).unwrap();
        writer.write_all(b"{}").unwrap();
        writer.finish().unwrap();
    }

    fn package_entry(
        name: &str,
        path: &str,
        data: &[u8],
        chapter: Option<i64>,
        size_override: Option<i64>,
    ) -> serde_json::Value {
        serde_json::json!({
            "name": name,
            "path": path,
            "sha256": sha256_hex(data),
            "size": size_override.unwrap_or(data.len() as i64),
            "chapter": chapter,
            "lesson": chapter,
            "subject": serde_json::Value::Null,
            "kind": serde_json::Value::Null,
            "school_year": serde_json::Value::Null,
            "tags": [],
        })
    }

    #[test]
    fn export_verify_round_trip() {
        let (base, lib, conn) = setup("roundtrip");
        let files = lib.list_files(&conn).unwrap();
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let zip_path = base.join("pkg.zip");
        let info = export_package(
            &conn,
            &lib.root().join("files"),
            &ids,
            &zip_path,
            false,
            false,
        )
        .unwrap();
        assert_eq!(info.count, ids.len());
        assert_eq!(info.missing_count, 0);

        let report = verify_package(&zip_path);
        assert!(report.ok, "problems: {:?}", report.problems);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_catches_tampered_member() {
        let (base, lib, conn) = setup("tamper");
        let files = lib.list_files(&conn).unwrap();
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let zip_path = base.join("pkg.zip");
        export_package(
            &conn,
            &lib.root().join("files"),
            &ids,
            &zip_path,
            false,
            false,
        )
        .unwrap();

        // Rewrite the zip with one member's bytes flipped.
        let tampered = base.join("tampered.zip");
        {
            let src = std::fs::File::open(&zip_path).unwrap();
            let mut archive = zip::ZipArchive::new(src).unwrap();
            let out = std::fs::File::create(&tampered).unwrap();
            let mut writer = zip::ZipWriter::new(out);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).unwrap();
                let name = entry.name().to_string();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                if name.starts_with("files/") && !data.is_empty() {
                    data[0] ^= 0xFF;
                }
                writer.start_file(&name, options).unwrap();
                writer.write_all(&data).unwrap();
            }
            writer.finish().unwrap();
        }

        let report = verify_package(&tampered);
        assert!(!report.ok);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("خراب یا تغییرکرده")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_package_round_trip_into_fresh_library() {
        let (base, lib, conn) = setup("import");
        let files = lib.list_files(&conn).unwrap();
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let zip_path = base.join("pkg.zip");
        export_package(
            &conn,
            &lib.root().join("files"),
            &ids,
            &zip_path,
            false,
            false,
        )
        .unwrap();

        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let report = import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        // The sample library holds one exact-duplicate pair, so the
        // second copy is dedup-skipped at import (like the Python app).
        assert_eq!(report.imported.len(), ids.len() - 1);
        assert_eq!(report.skipped.len(), 1);
        assert!(report.failed.is_empty());
        // classification-first: subjects are suggestions, never stored
        let summary = lib2.summary(&conn2).unwrap();
        assert_eq!(summary.unclassified, (ids.len() - 1) as i64);
        let math = report
            .imported
            .iter()
            .find(|s| s.subject.as_deref() == Some("ریاضی"))
            .expect("math suggestion");
        assert_eq!(math.chapter, Some(2));
        assert!(!math.tags.is_empty());

        // importing again skips everything as duplicates
        let again = import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert_eq!(again.imported.len(), 0);
        assert_eq!(again.skipped.len(), ids.len());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn backup_and_restore_round_trip() {
        let (base, lib, _conn) = setup("backup");
        let backup_path = base.join("backup.zip");
        let info = backup_library(&lib, &backup_path).unwrap();
        assert!(info.count > 0);
        assert!(verify_package(&backup_path).ok);

        let dest = base.join("restored");
        let count = restore_backup(&backup_path, &dest).unwrap();
        assert_eq!(count, info.count);
        assert!(dest.join("catalog.db").is_file());

        let restored_lib = Library::new(dest);
        let conn = restored_lib.connect().unwrap();
        let summary = restored_lib.summary(&conn).unwrap();
        assert_eq!(summary.total, info.count as i64);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_rejects_traversal_members() {
        let cases: [&str; 4] = [
            "files/..\\..\\evil.bat",
            "files/C:\\evil.bat",
            "/evil.txt",
            "files/sub/evil.txt",
        ];
        for (idx, arc) in cases.iter().enumerate() {
            let base = std::env::temp_dir().join(format!(
                "darspack-pkgslips-{idx}-{}",
                unique_temp_suffix()
            ));
            std::fs::create_dir_all(&base).unwrap();
            let data = b"evil-bytes".to_vec();
            let zip_path = base.join("crafted.zip");
            write_package_zip(
                &zip_path,
                &[(arc.to_string(), data.clone())],
                serde_json::json!([package_entry(
                    "evil.txt",
                    arc,
                    &data,
                    None,
                    None
                )]),
            );
            let dest = base.join("restored");
            let result = restore_backup(&zip_path, &dest);
            assert!(result.is_err(), "case {idx} ({arc}) must fail");
            assert!(!base.join("evil.bat").exists(), "case {idx}");
            assert!(!base.join("evil.txt").exists(), "case {idx}");
            assert!(
                !dest.join("files").join("sub").join("evil.txt").exists(),
                "case {idx}"
            );
            assert!(!dest.exists(), "case {idx}: partial restore removed");
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn capped_streams_reject_over_cap_bytes() {
        let mut src = std::io::Cursor::new(vec![7u8; 32]);
        let mut dst: Vec<u8> = Vec::new();
        assert!(copy_capped(&mut src, &mut dst, 8).is_err());
        assert!(dst.len() <= 8);

        let mut src = std::io::Cursor::new(vec![9u8; 32]);
        let mut dst: Vec<u8> = Vec::new();
        assert!(extract_member_capped(&mut src, &mut dst, 8).is_err());
        assert!(dst.len() <= 8);
    }

    #[test]
    fn import_rejects_oversized_and_blocked_members() {
        let (base, _lib, _conn) = setup("rejects");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();

        // Member bytes (16) exceed the manifest size (4).
        let big_data = vec![b'x'; 16];
        let big_zip = base.join("big.zip");
        write_package_zip(
            &big_zip,
            &[("files/001 - big.txt".to_string(), big_data.clone())],
            serde_json::json!([package_entry(
                "big.txt",
                "files/001 - big.txt",
                &big_data,
                None,
                Some(4)
            )]),
        );
        let report2 = import_package(
            &mut conn2,
            &lib2.root().join("files"),
            &big_zip,
            false,
        )
        .unwrap();
        assert_eq!(report2.failed, vec!["big.txt".to_string()]);
        assert!(report2.imported.is_empty());

        let exe_data = b"fake-program".to_vec();
        let exe_zip = base.join("exe.zip");
        write_package_zip(
            &exe_zip,
            &[("files/001 - evil.exe".to_string(), exe_data.clone())],
            serde_json::json!([package_entry(
                "evil.exe",
                "files/001 - evil.exe",
                &exe_data,
                None,
                None
            )]),
        );
        let report3 = import_package(
            &mut conn2,
            &lib2.root().join("files"),
            &exe_zip,
            false,
        )
        .unwrap();
        assert_eq!(report3.failed, vec!["evil.exe".to_string()]);
        assert!(report3.imported.is_empty());
        assert_eq!(lib2.summary(&conn2).unwrap().total, 0);
        let stored: Vec<_> = std::fs::read_dir(lib2.root().join("files"))
            .unwrap()
            .flatten()
            .collect();
        assert!(stored.is_empty(), "nothing stored: {stored:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_chapter_zero_becomes_none() {
        let (base, _lib, _conn) = setup("chapterzero");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = b"plain-note".to_vec();
        let zip_path = base.join("note.zip");
        write_package_zip(
            &zip_path,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "note.txt",
                "files/001 - note.txt",
                &data,
                Some(0),
                None
            )]),
        );
        let report = import_package(
            &mut conn2,
            &lib2.root().join("files"),
            &zip_path,
            false,
        )
        .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].chapter, None);
        let stored_chapter: Option<i64> = conn2
            .query_row(
                "SELECT chapter FROM files WHERE id = ?1",
                params![report.imported[0].file_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_chapter, None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_rename_failure_cleans_up() {
        let (base, _lib, _conn) = setup("renamefail");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        // The generated stored name for the first row, as a folder,
        // makes the final rename fail.
        std::fs::create_dir_all(lib2.root().join("files").join("000001.txt")).unwrap();
        let data = b"note-body".to_vec();
        let zip_path = base.join("note.zip");
        write_package_zip(
            &zip_path,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "note.txt",
                "files/001 - note.txt",
                &data,
                None,
                None
            )]),
        );
        let report = import_package(
            &mut conn2,
            &lib2.root().join("files"),
            &zip_path,
            false,
        )
        .unwrap();
        assert_eq!(report.failed, vec!["note.txt".to_string()]);
        assert!(report.imported.is_empty());
        assert_eq!(lib2.summary(&conn2).unwrap().total, 0);
        for entry in std::fs::read_dir(lib2.root().join("files")).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".imp_pkg_tmp_"), "leftover temp: {name}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_never_overwrites_orphan_of_reused_id() {
        let (base, _lib, _conn) = setup("orphanimport");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        // An orphan file at the first generated stored name: a
        // plain max(id)+1 allocation would reuse id 1 and rename
        // straight over it.
        let orphan = lib2.root().join("files").join("000001.txt");
        std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        std::fs::write(&orphan, b"orphan content").unwrap();

        let data = b"note-body".to_vec();
        let zip_path = base.join("note.zip");
        write_package_zip(
            &zip_path,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "note.txt",
                "files/001 - note.txt",
                &data,
                None,
                None
            )]),
        );
        let report = import_package(
            &mut conn2,
            &lib2.root().join("files"),
            &zip_path,
            false,
        )
        .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert!(report.failed.is_empty());
        assert_eq!(report.imported[0].file_id, 2);
        assert_eq!(std::fs::read(&orphan).unwrap(), b"orphan content");
        assert_eq!(
            std::fs::read(lib2.root().join("files").join("000002.txt")).unwrap(),
            data
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn export_rejects_non_plain_stored_name() {
        let (base, lib, conn) = setup("badstored");
        let files = lib.list_files(&conn).unwrap();
        let first_id = files[0].id;
        conn.execute(
            "UPDATE files SET stored_name = ?1 WHERE id = ?2",
            params!["../outside.txt", first_id],
        )
        .unwrap();
        std::fs::write(lib.root().join("outside.txt"), b"secret").unwrap();
        let zip_path = base.join("pkg.zip");
        let result = export_package(
            &conn,
            &lib.root().join("files"),
            &[first_id],
            &zip_path,
            true,
            false,
        );
        assert!(result.is_err());
        assert!(!zip_path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn export_skips_missing_stored_file_and_reports_it() {
        let (base, lib, conn) = setup("exportmissing");
        let files = lib.list_files(&conn).unwrap();
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let gone = &files[0];
        std::fs::remove_file(lib.root().join("files").join(&gone.stored_name)).unwrap();

        let zip_path = base.join("pkg.zip");
        let info = export_package(
            &conn,
            &lib.root().join("files"),
            &ids,
            &zip_path,
            false,
            true,
        )
        .unwrap();
        assert_eq!(info.count, ids.len() - 1);
        assert_eq!(info.missing_count, 1);
        assert_eq!(info.missing, vec![gone.original_name.clone()]);
        assert!(zip_path.is_file());
        assert!(verify_package(&zip_path).ok);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn backup_trash_feedback_and_drifted_file_round_trip() {
        let (base, lib, mut conn) = setup("backuptrash");
        let files = lib.list_files(&conn).unwrap();
        assert!(files.len() >= 2);
        let victim = files[0].clone();
        let drift = files[1].clone();
        let drift_bytes = b"changed on disk after cataloging".to_vec();
        std::fs::write(
            lib.root().join("files").join(&drift.stored_name),
            &drift_bytes,
        )
        .unwrap();
        lib.delete_files(&mut conn, &[victim.id]).unwrap();
        let trash = lib.list_trash();
        assert_eq!(trash.len(), 1);
        let trash_name = trash[0].trash_name.clone();
        std::fs::write(lib.root().join("feedback.jsonl"), "{\"x\":1}\n").unwrap();
        std::fs::write(
            lib.root().join("feedback_pending.json"),
            "[{\"payload\":{}}]",
        )
        .unwrap();
        drop(conn);

        let backup_path = base.join("backup.zip");
        let info = backup_library(&lib, &backup_path).unwrap();
        let verify = verify_package(&backup_path);
        assert!(verify.ok, "problems: {:?}", verify.problems);

        let dest = base.join("restored");
        let count = restore_backup(&backup_path, &dest).unwrap();
        assert_eq!(count, info.count);
        assert_eq!(
            std::fs::read_to_string(dest.join("feedback.jsonl")).unwrap(),
            "{\"x\":1}\n"
        );
        assert!(dest.join("feedback_pending.json").is_file());
        assert!(dest
            .join("files")
            .join(".trash")
            .join(&trash_name)
            .is_file());
        assert!(dest
            .join("files")
            .join(".trash_meta")
            .join(format!("{trash_name}.json"))
            .is_file());

        let restored_lib = Library::new(dest);
        let conn = restored_lib.connect().unwrap();
        assert_eq!(restored_lib.list_trash().len(), 1);
        let (sha, size): (String, i64) = conn
            .query_row(
                "SELECT sha256, size_bytes FROM files WHERE id = ?1",
                params![drift.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(sha, sha256_hex(&drift_bytes));
        assert_eq!(size, drift_bytes.len() as i64);
        let _ = std::fs::remove_dir_all(&base);
    }
}
