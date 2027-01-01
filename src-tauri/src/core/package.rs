//! Portable learning packages (بسته‌ی درس‌پک) and full-library backup.
//!
//! Port of the Python app's `core/manifest.py` + `core/backup.py`. A
//! package is a plain ZIP: `manifest.json` (machine list), `files/…`
//! (the files), `index.html` (Persian RTL list for any browser). A
//! backup is the same package with stored names preserved, plus a
//! `catalog.db` snapshot and a restore guide — so a backup verifies as
//! a package too. `verify` re-hashes every member and reports exactly
//! what is missing or changed; it never repairs anything.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::db;
use super::library::{
    claim_move_no_overwrite, heal_corrupt_stored, is_plain_stored_name, next_free_file_id,
    stored_bytes_match, sync_file_and_parent, ImportReport, ImportSuggestion, Library,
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
/// Whole-archive ceilings, applied to the declared (uncompressed)
/// sizes before any member is extracted, and again cumulatively
/// while streaming, so a small archive cannot expand without bound.
const MAX_PACKAGE_MEMBERS: usize = 100_000;
const MAX_MANIFEST_ENTRIES: usize = 100_000;
const MAX_VERIFY_PROBLEMS: usize = 500;
const MAX_PACKAGE_TOTAL_BYTES: u64 = 64 * 1024 * 1024 * 1024;
/// Ceiling on the uncompressed-to-compressed ratio for larger
/// members: a small archive must not expand into hours of hashing.
const MAX_COMPRESSION_RATIO: u64 = 100;
const RATIO_CHECK_MIN_BYTES: u64 = 1024 * 1024;
/// Headroom kept free when checking disk space before writing.
const FREE_SPACE_MARGIN_BYTES: u64 = 256 * 1024 * 1024;
/// Manifest metadata ceilings (characters unless noted). Values past
/// a ceiling are rejected per entry instead of being stored, listed,
/// or rendered at arbitrary length.
const MAX_ENTRY_NAME_CHARS: usize = 512;
const MAX_ENTRY_PATH_CHARS: usize = 1024;
const MAX_SUBJECT_CHARS: usize = 120;
const MAX_SCHOOL_YEAR_CHARS: usize = 64;
const MAX_KIND_CHARS: usize = 64;
const MAX_TAGS_PER_ENTRY: usize = 50;
const MAX_TAG_CHARS: usize = 64;
const MAX_CHAPTER_OR_LESSON: i64 = 999;
/// Bounded retries when claiming a stored destination name.
const MAX_CLAIM_ATTEMPTS: usize = 8;
/// Ids per lookup query, well under the bound-parameter limit.
const FETCH_ID_CHUNK: usize = 500;
const FEEDBACK_MEMBER_NAMES: [&str; 3] = [
    "feedback.jsonl",
    "feedback_pending.json",
    "feedback_draft.json",
];
const BLOCKED_PACKAGE_EXTS: &[&str] = &[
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
        .is_some_and(is_plain_stored_name)
}

/// Member names and declared sizes of an archive, checked against
/// the whole-archive ceilings before any extraction: member count,
/// cumulative uncompressed size, and duplicate member names. The
/// error text is a plain problem description for callers to wrap.
fn checked_member_names(
    archive: &mut zip::ZipArchive<std::fs::File>,
) -> Result<(Vec<String>, HashMap<String, u64>), String> {
    if archive.len() > MAX_PACKAGE_MEMBERS {
        return Err("بسته بیش از حد مجاز عضو دارد".to_string());
    }
    let mut names: Vec<String> = Vec::with_capacity(archive.len());
    let mut sizes: HashMap<String, u64> = HashMap::new();
    let mut folded_names: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        total = total.saturating_add(entry.size());
        if total > MAX_PACKAGE_TOTAL_BYTES {
            return Err("اندازه‌ی مجموع اعضای بسته بیش از حد مجاز است".to_string());
        }
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        let size = entry.size();
        let compressed = entry.compressed_size();
        drop(entry);
        if size >= RATIO_CHECK_MIN_BYTES
            && (compressed == 0 || size > compressed.saturating_mul(MAX_COMPRESSION_RATIO))
        {
            return Err(format!("نسبت فشرده‌سازی غیرعادی در عضو بسته: {name}"));
        }
        if sizes.insert(name.clone(), size).is_some() {
            return Err(format!("عضو تکراری در بسته: {name}"));
        }
        if !folded_names.insert(name.to_lowercase()) {
            return Err(format!("عضو تکراری در بسته: {name}"));
        }
        names.push(name);
    }
    Ok((names, sizes))
}

/// Problem when a manifest carries a version other than the one
/// this build writes and reads.
fn manifest_version_problem(value: &serde_json::Value) -> Option<String> {
    if value.get("version").and_then(|v| v.as_i64()) != Some(VERSION) {
        Some("نسخه‌ی بسته پشتیبانی نمی‌شود".to_string())
    } else {
        None
    }
}

/// Keep a verification problem list bounded, noting the count of
/// problems past the limit instead of listing each one.
fn cap_problems(problems: &mut Vec<String>) {
    if problems.len() > MAX_VERIFY_PROBLEMS {
        let extra = problems.len() - MAX_VERIFY_PROBLEMS;
        problems.truncate(MAX_VERIFY_PROBLEMS);
        problems.push(format!("موارد دیگر نیز یافت شد: {extra} مورد"));
    }
}

fn manifest_entry_over_bound(entry: &ManifestEntry) -> bool {
    entry.name.chars().count() > MAX_ENTRY_NAME_CHARS
        || entry.path.chars().count() > MAX_ENTRY_PATH_CHARS
        || entry
            .subject
            .as_deref()
            .is_some_and(|s| s.chars().count() > MAX_SUBJECT_CHARS)
        || entry
            .school_year
            .as_deref()
            .is_some_and(|s| s.chars().count() > MAX_SCHOOL_YEAR_CHARS)
        || entry
            .kind
            .as_deref()
            .is_some_and(|s| s.chars().count() > MAX_KIND_CHARS)
        || entry.tags.len() > MAX_TAGS_PER_ENTRY
        || entry.tags.iter().any(|t| t.chars().count() > MAX_TAG_CHARS)
}

fn verify_entry_over_bound(entry: &serde_json::Value) -> bool {
    let over = |key: &str, max: usize| {
        entry
            .get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.chars().count() > max)
    };
    if over("name", MAX_ENTRY_NAME_CHARS)
        || over("path", MAX_ENTRY_PATH_CHARS)
        || over("subject", MAX_SUBJECT_CHARS)
        || over("school_year", MAX_SCHOOL_YEAR_CHARS)
        || over("kind", MAX_KIND_CHARS)
    {
        return true;
    }
    match entry.get("tags").and_then(|t| t.as_array()) {
        Some(tags) => {
            tags.len() > MAX_TAGS_PER_ENTRY
                || tags.iter().any(|t| {
                    t.as_str()
                        .is_some_and(|s| s.chars().count() > MAX_TAG_CHARS)
                })
        }
        None => false,
    }
}

/// Compare catalog rows `(stored_name, size, sha256, available)` with
/// manifest entries `(path, size, sha256)`. Rows marked available
/// with a stored name claim exactly one manifest entry at
/// `files/<stored_name>` with matching size and hash; every manifest
/// entry must be claimed by exactly one such row. Rows that are
/// unavailable or have no stored name need no entry.
fn catalog_manifest_problems(
    rows: &[(String, i64, String, i64)],
    manifest: &[(String, i64, String)],
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut by_path: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for (path, size, sha) in manifest {
        by_path
            .entry(path.clone())
            .or_default()
            .push((*size, sha.clone()));
    }
    let mut claims: HashSet<String> = HashSet::new();
    for (stored_name, size, sha, available) in rows {
        if *available == 0 || stored_name.is_empty() {
            continue;
        }
        if !is_plain_stored_name(stored_name) {
            problems.push(format!("نام ذخیره‌شده ناامن در کاتالوگ بسته: {stored_name}"));
            continue;
        }
        if !claims.insert(stored_name.clone()) {
            problems.push(format!(
                "نام ذخیره‌شده تکراری در کاتالوگ بسته: {stored_name}"
            ));
            continue;
        }
        let key = format!("files/{stored_name}");
        match by_path.get(&key) {
            None => problems.push(format!("گم‌شده در بسته: {key}")),
            Some(entries) if entries.len() != 1 => {
                problems.push(format!("مسیر تکراری در فهرست بسته: {key}"))
            }
            Some(entries) => {
                let (manifest_size, manifest_sha) = &entries[0];
                if *manifest_size != *size || !manifest_sha.eq_ignore_ascii_case(sha) {
                    problems.push(format!("اندازه یا هش فایل با کاتالوگ بسته نمی‌خواند: {key}"));
                }
            }
        }
    }
    for path in by_path.keys() {
        let claimed = path
            .strip_prefix("files/")
            .is_some_and(|stored| claims.contains(stored));
        if !claimed {
            problems.push(format!("عضو فهرست بسته در کاتالوگ نیست: {path}"));
        }
    }
    problems
}

/// Extract the `catalog.db` member to a private temp file and check
/// that it parses as a catalog of the expected shape and schema
/// version, and that its rows match the manifest entries. Returns
/// problem descriptions; an absent member yields none. The temp
/// file is removed on every path.
fn catalog_member_problems(
    archive: &mut zip::ZipArchive<std::fs::File>,
    manifest: &[(String, i64, String)],
) -> Vec<String> {
    let mut member = match archive.by_name("catalog.db") {
        Ok(m) => m,
        Err(_) => return Vec::new(),
    };
    if member.size() > MAX_CATALOG_BYTES {
        return vec!["catalog.db در بسته بیش از اندازه‌ی مجاز است".to_string()];
    }
    let temp_path =
        std::env::temp_dir().join(format!(".darspack-catcheck-{}.db", unique_temp_suffix()));
    let result = (|| -> Result<Vec<String>, String> {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(err_text)?;
        copy_capped(&mut member, &mut out, MAX_CATALOG_BYTES)?;
        drop(out);
        let conn = db::open_existing(&temp_path).map_err(|e| e.to_string())?;
        db::validate_expected_columns(&conn)?;
        let mut problems: Vec<String> = Vec::new();
        {
            let mut stmt = conn
                .prepare("PRAGMA integrity_check")
                .map_err(|e| e.to_string())?;
            let lines: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if lines.is_empty() || lines.iter().any(|line| line != "ok") {
                problems.push(
                    "catalog.db در بسته معتبر نیست: بررسی یکپارچگی پایگاه داده موفق نبود"
                        .to_string(),
                );
                return Ok(problems);
            }
        }
        {
            let mut stmt = conn
                .prepare(
                    "SELECT type, name FROM sqlite_master \
                     WHERE type IN ('trigger', 'view') ORDER BY type, name",
                )
                .map_err(|e| e.to_string())?;
            let extras: Vec<String> = stmt
                .query_map([], |r| {
                    Ok(format!(
                        "{}:{}",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if !extras.is_empty() {
                problems.push(format!(
                    "catalog.db در بسته معتبر نیست: عضو اضافی در پایگاه داده: {}",
                    extras.join(", ")
                ));
            }
        }
        let mistyped: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE typeof(stored_name) <> 'text' \
                 OR typeof(original_name) <> 'text' OR typeof(name_norm) <> 'text' \
                 OR typeof(size_bytes) <> 'integer' OR typeof(sha256) <> 'text' \
                 OR typeof(imported_at) <> 'text' OR typeof(available) <> 'integer' \
                 OR (subject_id IS NOT NULL AND typeof(subject_id) <> 'integer') \
                 OR (teacher_id IS NOT NULL AND typeof(teacher_id) <> 'integer') \
                 OR (chapter IS NOT NULL AND typeof(chapter) <> 'integer') \
                 OR (lesson IS NOT NULL AND typeof(lesson) <> 'integer') \
                 OR (school_year IS NOT NULL AND typeof(school_year) <> 'text') \
                 OR (kind IS NOT NULL AND typeof(kind) <> 'text') \
                 OR (note IS NOT NULL AND typeof(note) <> 'text')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if mistyped > 0 {
            problems
                .push("catalog.db در بسته معتبر نیست: نوع ستون‌های فایل‌ها معتبر نیست".to_string());
        }
        let out_of_bounds: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE length(stored_name) > 255 \
                 OR length(original_name) > 500 OR length(name_norm) > 1000 \
                 OR length(sha256) > 128 OR length(imported_at) > 64 \
                 OR (school_year IS NOT NULL AND length(school_year) > 64) \
                 OR length(COALESCE(note, '')) > 2000 \
                 OR (kind IS NOT NULL AND length(kind) > 64) \
                 OR (chapter IS NOT NULL AND (chapter < 1 OR chapter > 999)) \
                 OR (lesson IS NOT NULL AND (lesson < 1 OR lesson > 999))",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let bad_names: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM subjects \
                         WHERE typeof(name) <> 'text' OR length(name) > 120) \
                 + (SELECT COUNT(*) FROM teachers \
                         WHERE typeof(name) <> 'text' OR length(name) > 120) \
                 + (SELECT COUNT(*) FROM tags \
                         WHERE typeof(name) <> 'text' OR length(name) > 100)",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if out_of_bounds > 0 || bad_names > 0 {
            problems.push(
                "catalog.db در بسته معتبر نیست: متن یا مقدار یک ردیف از محدوده‌ی مجاز خارج است"
                    .to_string(),
            );
        }
        let dangling: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM files \
                         WHERE (subject_id IS NOT NULL AND NOT EXISTS \
                                 (SELECT 1 FROM subjects WHERE id = files.subject_id)) \
                            OR (teacher_id IS NOT NULL AND NOT EXISTS \
                                 (SELECT 1 FROM teachers WHERE id = files.teacher_id))) \
                 + (SELECT COUNT(*) FROM file_tags \
                         WHERE NOT EXISTS (SELECT 1 FROM files WHERE id = file_tags.file_id) \
                            OR NOT EXISTS (SELECT 1 FROM tags WHERE id = file_tags.tag_id))",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if dangling > 0 {
            problems.push("catalog.db در بسته معتبر نیست: ارجاع به ردیف ناموجود دارد".to_string());
        }
        let mut stmt = conn
            .prepare("SELECT stored_name, size_bytes, sha256, available FROM files ORDER BY id")
            .map_err(|e| e.to_string())?;
        let raw_rows: Vec<(
            rusqlite::types::Value,
            rusqlite::types::Value,
            rusqlite::types::Value,
            rusqlite::types::Value,
        )> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        let mut rows: Vec<(String, i64, String, i64)> = Vec::new();
        for (stored_name, size, sha, available) in raw_rows {
            if let (
                rusqlite::types::Value::Text(stored_name),
                rusqlite::types::Value::Integer(size),
                rusqlite::types::Value::Text(sha),
                rusqlite::types::Value::Integer(available),
            ) = (stored_name, size, sha, available)
            {
                rows.push((stored_name, size, sha, available));
            }
        }
        problems.extend(catalog_manifest_problems(&rows, manifest));
        Ok(problems)
    })();
    drop(member);
    let _ = std::fs::remove_file(&temp_path);
    let _ = std::fs::remove_file(format!("{}-wal", temp_path.to_string_lossy()));
    let _ = std::fs::remove_file(format!("{}-shm", temp_path.to_string_lossy()));
    match result {
        Ok(problems) => problems,
        Err(e) => vec![format!("catalog.db در بسته معتبر نیست: {e}")],
    }
}

/// Read one ZIP member into memory under a hard byte cap.
fn member_bytes_capped(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    cap: u64,
) -> Result<Vec<u8>, String> {
    let mut member = archive.by_name(name).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    copy_capped(&mut member, &mut out, cap)?;
    Ok(out)
}

/// Problem when a JSON member cannot be parsed within its cap.
fn json_member_problem(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    cap: u64,
) -> Option<String> {
    match member_bytes_capped(archive, name, cap) {
        Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(_) => None,
            Err(_) => Some(format!("{name} در بسته معتبر نیست")),
        },
        Err(_) => Some(format!("{name} در بسته معتبر نیست")),
    }
}

/// Problem when a JSON-lines member has a line that cannot be parsed.
fn feedback_lines_problem(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    cap: u64,
) -> Option<String> {
    let bytes = match member_bytes_capped(archive, name, cap) {
        Ok(bytes) => bytes,
        Err(_) => return Some(format!("{name} در بسته معتبر نیست")),
    };
    let text = String::from_utf8_lossy(&bytes);
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if serde_json::from_str::<serde_json::Value>(line).is_err() {
            return Some(format!("{name} در بسته معتبر نیست: خط {}", index + 1));
        }
    }
    None
}

fn sync_dir(path: &Path) -> Result<(), String> {
    match std::fs::File::open(path) {
        Ok(dir) => dir.sync_all().map_err(err_text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Ok(()),
    }
}

fn sync_parent_dir(path: &Path) -> Result<(), String> {
    match path.parent() {
        Some(parent) => sync_dir(parent),
        None => Ok(()),
    }
}

fn is_known_extra_member(name: &str) -> bool {
    KNOWN_EXTRA_MEMBERS.contains(&name)
        || FEEDBACK_MEMBER_NAMES.contains(&name)
        || name
            .strip_prefix("files/.trash/")
            .is_some_and(is_plain_stored_name)
        || name
            .strip_prefix("files/.trash_meta/")
            .is_some_and(is_plain_stored_name)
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
            if !ext.is_empty() && ext.len() <= 32 && ext.chars().all(|c| c.is_alphanumeric()) {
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
fn copy_capped<R: Read, W: Write>(reader: &mut R, writer: &mut W, cap: u64) -> Result<u64, String> {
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

/// Outcome of a failed destination claim: the destination is
/// already occupied, or the move failed for another reason.
#[derive(Debug)]
enum ClaimFailure {
    AlreadyExists,
    Other(String),
}

/// Classify a failed claim by whether the destination is present.
fn claim_failure(dest_exists: bool, error: String) -> ClaimFailure {
    if dest_exists {
        ClaimFailure::AlreadyExists
    } else {
        ClaimFailure::Other(error)
    }
}

/// Move `src` to `dest` without overwriting, classifying failures
/// for callers that retry on an occupied destination.
fn claim_move_package(src: &Path, dest: &Path) -> Result<(), ClaimFailure> {
    match claim_move_no_overwrite(src, dest) {
        Ok(()) => Ok(()),
        Err(e) => Err(claim_failure(std::fs::symlink_metadata(dest).is_ok(), e)),
    }
}

/// Whether a failed row insert reports its primary key as taken.
fn insert_conflict_is_pk(message: &str) -> bool {
    message.contains("UNIQUE constraint failed: files.id")
}

fn nearest_existing_path(path: &Path) -> PathBuf {
    let mut current = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    while !current.exists() {
        if !current.pop() {
            return PathBuf::from(".");
        }
    }
    current
}

#[cfg(windows)]
fn available_bytes_at(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available: *mut u64,
            total_bytes: *mut u64,
            total_free_bytes: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available: u64 = 0;
    // SAFETY: the wide buffer is a live NUL-terminated UTF-16 path, and the
    // available-bytes output pointer is valid for one u64 write.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        Some(available)
    } else {
        None
    }
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
fn available_bytes_at(path: &Path) -> Option<u64> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;
    #[repr(C)]
    struct StatVfs {
        f_bsize: u64,
        f_frsize: u64,
        _f_blocks: u64,
        _f_bfree: u64,
        f_bavail: u64,
        _f_files: u64,
        _f_ffree: u64,
        _f_favail: u64,
        _f_fsid: u64,
        _f_flag: u64,
        _f_namemax: u64,
        _spare: [u32; 6],
    }
    extern "C" {
        fn statvfs(path: *const c_char, buf: *mut StatVfs) -> i32;
    }
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut buf = std::mem::MaybeUninit::<StatVfs>::zeroed();
    // SAFETY: the C path is NUL-terminated and buf is writable storage
    // of the C struct layout declared above.
    let rc = unsafe { statvfs(c_path.as_ptr(), buf.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so the buffer was initialized.
    let buf = unsafe { buf.assume_init() };
    let block = if buf.f_frsize > 0 {
        buf.f_frsize
    } else {
        buf.f_bsize
    };
    Some(buf.f_bavail.saturating_mul(block))
}

#[cfg(not(any(windows, all(target_os = "linux", target_pointer_width = "64"))))]
fn available_bytes_at(_path: &Path) -> Option<u64> {
    None
}

/// Refuse a write when the filesystem holding path reports less free
/// space than needed plus a fixed headroom. Platforms without a free
/// space query skip this check instead of guessing.
fn ensure_free_space(path: &Path, needed: u64) -> Result<(), String> {
    if needed == 0 {
        return Ok(());
    }
    let Some(free) = available_bytes_at(&nearest_existing_path(path)) else {
        return Ok(());
    };
    let required = needed.saturating_add(FREE_SPACE_MARGIN_BYTES);
    if free < required {
        return Err(err_text("فضای خالی دیسک برای نوشتن این حجم کافی نیست"));
    }
    Ok(())
}

/// Per-member ceiling applied when a package member is imported,
/// matching the ceiling applied when a backup member is restored.
fn import_member_cap(declared_size: u64) -> u64 {
    declared_size.min(MAX_RESTORED_MEMBER_BYTES)
}

/// Refuse, before writing, an archive whose measurable members
/// would pass the ceilings that verification and restore enforce:
/// member count, total size, and per-member size by member kind.
fn creation_ceiling_error(members: &[(String, u64)]) -> Option<String> {
    if members.len() > MAX_PACKAGE_MEMBERS {
        return Some(err_text(
            "بسته‌ای که ساخته شود بیش از حد مجاز عضو دارد و قابل بازیابی نخواهد بود",
        ));
    }
    let mut total: u64 = 0;
    for (name, size) in members {
        total = total.saturating_add(*size);
        if total > MAX_PACKAGE_TOTAL_BYTES {
            return Some(err_text(
                "بسته‌ای که ساخته شود از اندازه‌ی مجاز بزرگ‌تر است و قابل بازیابی نخواهد بود",
            ));
        }
        let cap = if name == "catalog.db" {
            MAX_CATALOG_BYTES
        } else if FEEDBACK_MEMBER_NAMES.contains(&name.as_str()) {
            MAX_FEEDBACK_BYTES
        } else {
            MAX_RESTORED_MEMBER_BYTES
        };
        if *size > cap {
            return Some(err_text(format!(
                "{name} در بسته‌ای که ساخته می‌شود بیش از اندازه‌ی مجاز است و قابل بازیابی نخواهد بود"
            )));
        }
    }
    None
}

/// Read a whole stream up to `cap` bytes. A longer stream is an
/// error even when a header declared a smaller size, because the
/// cap is enforced on the bytes actually read.
fn read_manifest_bytes_capped<R: Read>(reader: &mut R, cap: u64) -> Result<Vec<u8>, String> {
    let mut limited = reader.take(cap.saturating_add(1));
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes).map_err(err_text)?;
    if bytes.len() as u64 > cap {
        return Err("manifest.json غیرعادی بزرگ است — بسته معتبر نیست".to_string());
    }
    Ok(bytes)
}

/// Turn a filename into a safe ZIP member name (Persian kept):
/// runs of `\/:*?"<>|` and control chars become a single `_`.
pub fn safe_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_was_unsafe = false;
    for ch in name.chars() {
        let unsafe_ch = matches!(
            ch,
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\r' | '\n'
        );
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
fn make_index_html(manifest: &Manifest) -> String {
    let mut rows = String::new();
    for e in &manifest.files {
        let chapter = match e.chapter {
            Some(c) if (1..=MAX_CHAPTER_OR_LESSON).contains(&c) => format!("فصل {c}"),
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

/// Ids with repeats removed, keeping the first occurrence order.
fn dedupe_ids(file_ids: &[i64]) -> Vec<i64> {
    let mut seen: HashSet<i64> = HashSet::new();
    file_ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect()
}

/// Deduped ids split into chunks of at most `chunk_size`.
fn id_chunks(file_ids: &[i64], chunk_size: usize) -> Vec<Vec<i64>> {
    dedupe_ids(file_ids)
        .chunks(chunk_size.max(1))
        .map(|chunk| chunk.to_vec())
        .collect()
}

/// Keep the first row per stored name, so one stored file is
/// emitted once even when several rows point at it.
fn dedupe_rows_by_stored_name(rows: Vec<FetchRow>) -> Vec<FetchRow> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        if !row.stored_name.is_empty() && !seen.insert(row.stored_name.clone()) {
            continue;
        }
        out.push(row);
    }
    out
}

/// Manifest entries for `file_ids`, in the order given.
fn fetch_entries(conn: &Connection, file_ids: &[i64]) -> Result<Vec<FetchRow>, String> {
    let chunks = id_chunks(file_ids, FETCH_ID_CHUNK);
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_id: std::collections::HashMap<i64, FetchRow> = std::collections::HashMap::new();
    for chunk in &chunks {
        let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT f.id, f.original_name, f.sha256, f.size_bytes, s.name, \
             f.chapter, f.lesson, f.school_year, f.kind, f.stored_name \
             FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
             WHERE f.id IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(err_text)?;
        let param_list: Vec<rusqlite::types::Value> = chunk
            .iter()
            .map(|id| rusqlite::types::Value::Integer(*id))
            .collect();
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
        by_id.extend(rows);
    }

    // Tags per file (small IN queries would also do; one pass is fine).
    let mut tag_map: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT ft.file_id, t.name FROM tags t \
                 JOIN file_tags ft ON ft.tag_id = t.id ORDER BY t.name",
            )
            .map_err(err_text)?;
        let tag_rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        for (file_id, tag) in tag_rows {
            tag_map.entry(file_id).or_default().push(tag);
        }
    }

    let mut out = Vec::new();
    for chunk in &chunks {
        for id in chunk {
            let mut row = by_id
                .get(id)
                .cloned()
                .ok_or_else(|| format!("فایل پیدا نشد: {id}"))?;
            row.entry.tags = tag_map.get(id).cloned().unwrap_or_default();
            out.push(row);
        }
    }
    Ok(out)
}

struct RepairTarget {
    id: i64,
    stored_name: String,
    original_name: String,
    subject: Option<String>,
    chapter: Option<i64>,
    lesson: Option<i64>,
    kind: Option<String>,
    size_bytes: i64,
}

struct ExportOptions {
    stored_names: bool,
    skip_missing: bool,
    sync_catalog_hashes: bool,
    extra_missing: Vec<String>,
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
        &[],
        ExportOptions {
            stored_names,
            skip_missing,
            sync_catalog_hashes: false,
            extra_missing: Vec::new(),
        },
    )
}

fn export_with_extras(
    conn: &Connection,
    files_dir: &Path,
    file_ids: &[i64],
    out_path: &Path,
    extras: &[(String, ExtraSource)],
    options: ExportOptions,
) -> Result<ExportInfo, String> {
    let ExportOptions {
        stored_names,
        skip_missing,
        sync_catalog_hashes,
        extra_missing,
    } = options;
    let entries = dedupe_rows_by_stored_name(fetch_entries(conn, file_ids)?);
    {
        let mut measurable: Vec<(String, u64)> = Vec::new();
        for row in &entries {
            if is_plain_stored_name(&row.stored_name) {
                let src = files_dir.join(&row.stored_name);
                let is_link = std::fs::symlink_metadata(&src)
                    .map(|md| md.file_type().is_symlink())
                    .unwrap_or(false);
                if !is_link {
                    if let Ok(md) = std::fs::metadata(&src) {
                        if md.is_file() {
                            measurable.push((format!("files/{}", row.stored_name), md.len()));
                        }
                    }
                }
            }
        }
        measurable.push(("manifest.json".to_string(), 0));
        measurable.push(("index.html".to_string(), 0));
        for (arc_name, source) in extras {
            match source {
                ExtraSource::Bytes(bytes) => {
                    measurable.push((arc_name.clone(), bytes.len() as u64));
                }
                ExtraSource::File(path) => {
                    let is_link = std::fs::symlink_metadata(path)
                        .map(|md| md.file_type().is_symlink())
                        .unwrap_or(false);
                    if !is_link {
                        if let Ok(md) = std::fs::metadata(path) {
                            if md.is_file() {
                                measurable.push((arc_name.clone(), md.len()));
                            }
                        }
                    }
                }
            }
        }
        if let Some(e) = creation_ceiling_error(&measurable) {
            return Err(e);
        }
        let needed = measurable
            .iter()
            .fold(0u64, |acc, (_, size)| acc.saturating_add(*size));
        ensure_free_space(out_path, needed)?;
    }
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(err_text)?;
    }
    if out_path.symlink_metadata().is_ok() {
        return Err(err_text("فایل مقصد از قبل وجود دارد"));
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
            let is_link = std::fs::symlink_metadata(&src)
                .map(|md| md.file_type().is_symlink())
                .unwrap_or(false);
            if is_link || !src.is_file() {
                if skip_missing {
                    missing.push(row.entry.name.clone());
                    continue;
                }
                if is_link {
                    return Err(format!(
                        "فایل پیوند است و در بسته کپی نمی‌شود: {} ({})",
                        src.to_string_lossy(),
                        row.entry.name
                    ));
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
                let read = src_file.read(&mut buffer).map_err(err_text)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                writer.write_all(&buffer[..read]).map_err(err_text)?;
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
                // The bytes are present and now match the snapshot's
                // catalog row, so the availability flag agrees with
                // the exported manifest.
                conn.execute(
                    "UPDATE files SET sha256 = ?1, size_bytes = ?2, available = 1 \
                     WHERE id = ?3",
                    params![entry.sha256, entry.size, row_id],
                )
                .map_err(err_text)?;
            }
            manifest.files.push(entry);
        }

        let manifest_bytes = serde_json::to_string_pretty(&manifest).map_err(err_text)?;
        writer
            .start_file("manifest.json", options)
            .map_err(err_text)?;
        writer
            .write_all(manifest_bytes.as_bytes())
            .map_err(err_text)?;
        writer.start_file("index.html", options).map_err(err_text)?;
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
                    let is_link = std::fs::symlink_metadata(path)
                        .map(|md| md.file_type().is_symlink())
                        .unwrap_or(false);
                    if is_link {
                        return Err(err_text(format!(
                            "فایل پیوند است و در بسته کپی نمی‌شود: {}",
                            path.to_string_lossy()
                        )));
                    }
                    let mut extra_file = std::fs::File::open(path).map_err(err_text)?;
                    std::io::copy(&mut extra_file, &mut writer).map_err(err_text)?;
                }
            };
        }

        let finished = writer.finish().map_err(err_text)?;
        finished.sync_all().map_err(err_text)?;
        Ok((manifest_bytes.into_bytes(), missing, manifest.files.len()))
    })();

    let (manifest_bytes, missing, count) = match write_result {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
    };
    // Claim the destination without overwriting, so an existing
    // destination is never replaced, whatever appears there after
    // the early check.
    match claim_move_package(&tmp_path, out_path) {
        Ok(()) => {}
        Err(ClaimFailure::AlreadyExists) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err_text("فایل مقصد از قبل وجود دارد"));
        }
        Err(ClaimFailure::Other(e)) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
    }
    sync_parent_dir(out_path)?;
    let mut missing = missing;
    missing.extend(extra_missing);
    Ok(ExportInfo {
        path: out_path.to_string_lossy().into_owned(),
        count,
        manifest_sha256: sha256_hex(&manifest_bytes),
        missing_count: missing.len(),
        missing,
    })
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
    verify_archive(&mut archive)
}

/// Verification over an already open archive, so a caller that
/// extracts afterwards reads the same bytes it checked.
fn verify_archive(archive: &mut zip::ZipArchive<std::fs::File>) -> VerifyReport {
    let (names, member_sizes) = match checked_member_names(archive) {
        Ok(v) => v,
        Err(p) => {
            return VerifyReport {
                ok: false,
                problems: vec![p],
            }
        }
    };
    let name_set: HashSet<String> = names.iter().cloned().collect();

    // Manifest payload + protective size guard, like the Python app.
    let manifest_value: serde_json::Value = {
        let mut entry = match archive.by_name("manifest.json") {
            Ok(e) => e,
            Err(_) => {
                return VerifyReport {
                    ok: false,
                    problems: vec!["manifest.json در بسته نیست — بسته معتبر نیست".to_string()],
                }
            }
        };
        if entry.size() > MAX_MANIFEST_BYTES {
            return VerifyReport {
                ok: false,
                problems: vec!["manifest.json غیرعادی بزرگ است — بسته معتبر نیست".to_string()],
            };
        }
        let bytes = match read_manifest_bytes_capped(&mut entry, MAX_MANIFEST_BYTES) {
            Ok(v) => v,
            Err(e) if e == "manifest.json غیرعادی بزرگ است — بسته معتبر نیست" => {
                return VerifyReport {
                    ok: false,
                    problems: vec![e],
                }
            }
            Err(_) => {
                return VerifyReport {
                    ok: false,
                    problems: vec!["manifest.json مخدوش است — بسته معتبر نیست".to_string()],
                }
            }
        };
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
    if let Some(problem) = manifest_version_problem(&manifest_value) {
        return VerifyReport {
            ok: false,
            problems: vec![problem],
        };
    }
    let Some(files) = manifest_value.get("files").and_then(|f| f.as_array()) else {
        return VerifyReport {
            ok: false,
            problems: vec!["فهرست فایل‌ها در manifest.json معتبر نیست".to_string()],
        };
    };
    if files.len() > MAX_MANIFEST_ENTRIES {
        return VerifyReport {
            ok: false,
            problems: vec!["فهرست فایل‌ها در manifest.json بیش از حد مجاز است".to_string()],
        };
    }

    let mut problems: Vec<String> = Vec::new();
    let mut listed: HashSet<String> = HashSet::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut manifest_catalog_entries: Vec<(String, i64, String)> = Vec::new();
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
        manifest_catalog_entries.push((
            arc.to_string(),
            entry.get("size").and_then(|s| s.as_i64()).unwrap_or(-1),
            entry
                .get("sha256")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string(),
        ));
        if !seen_paths.insert(arc.to_string()) {
            problems.push(format!("مسیر تکراری در فهرست بسته: {arc}"));
            continue;
        }
        listed.insert(arc.to_string());
        if !is_safe_files_member(arc) {
            problems.push(format!("نام مسیر ناامن است: {name} ({arc})"));
            continue;
        }
        if verify_entry_over_bound(entry) {
            problems.push(format!("فراداده‌ی رکورد بیش از حد مجاز است: {name}"));
            continue;
        }
        if !name_set.contains(arc) {
            problems.push(format!("گم‌شده: {name} ({arc})"));
            continue;
        }

        let member_size = archive.by_name(arc).map(|f| f.size() as i64).unwrap_or(-1);
        let expected_size = entry.get("size").and_then(|s| s.as_i64());
        if expected_size != Some(member_size) {
            problems.push(format!("اندازه‌ی فایل متفاوت است: {name}"));
            continue;
        }

        let digest_result = (|| -> Result<String, String> {
            let member = archive.by_name(arc).map_err(|e| e.to_string())?;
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
                let expected = entry.get("sha256").and_then(|s| s.as_str()).unwrap_or("");
                if digest != expected {
                    problems.push(format!("خراب یا تغییرکرده: {name}"));
                }
            }
        }
    }

    // Backup members, when present, are validated in their own
    // right: catalog shape, trash member safety, feedback sizes.
    // A plain package simply has none of them.
    for name in &names {
        let declared = member_sizes.get(name).copied().unwrap_or(0);
        if name == "catalog.db" {
            if declared > MAX_CATALOG_BYTES {
                problems.push("catalog.db در بسته بیش از اندازه‌ی مجاز است".to_string());
            }
        } else if FEEDBACK_MEMBER_NAMES.contains(&name.as_str()) {
            if declared > MAX_FEEDBACK_BYTES {
                problems.push(format!("{name} در بسته بیش از اندازه‌ی مجاز است"));
            }
        } else if let Some(rest) = name.strip_prefix("files/.trash/") {
            if !is_plain_stored_name(rest) {
                problems.push(format!("نام عضو ناامن است: {name}"));
            }
        } else if let Some(rest) = name.strip_prefix("files/.trash_meta/") {
            if !is_plain_stored_name(rest) {
                problems.push(format!("نام عضو ناامن است: {name}"));
            }
        }
    }
    if name_set.contains("catalog.db") {
        problems.extend(catalog_member_problems(archive, &manifest_catalog_entries));
    }

    for name in &names {
        let declared = member_sizes.get(name).copied().unwrap_or(0);
        if name == "feedback.jsonl" {
            if declared <= MAX_FEEDBACK_BYTES {
                if let Some(problem) = feedback_lines_problem(archive, name, MAX_FEEDBACK_BYTES) {
                    problems.push(problem);
                }
            }
        } else if name == "feedback_pending.json" || name == "feedback_draft.json" {
            if declared <= MAX_FEEDBACK_BYTES {
                if let Some(problem) = json_member_problem(archive, name, MAX_FEEDBACK_BYTES) {
                    problems.push(problem);
                }
            }
        } else if name.starts_with("files/.trash_meta/") && name.ends_with(".json") {
            if let Some(problem) = json_member_problem(archive, name, MAX_MANIFEST_BYTES) {
                problems.push(problem);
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

    cap_problems(&mut problems);
    VerifyReport {
        ok: problems.is_empty(),
        problems,
    }
}

/// Parse a package's manifest entries (tolerant reader for import).
fn read_manifest_entries(zip_path: &Path) -> Result<Vec<ManifestEntry>, String> {
    let file = std::fs::File::open(zip_path).map_err(err_text)?;
    let mut archive = zip::ZipArchive::new(file).map_err(err_text)?;
    read_manifest_entries_from_archive(&mut archive)
}

/// Manifest entries read from an already open archive.
fn read_manifest_entries_from_archive(
    archive: &mut zip::ZipArchive<std::fs::File>,
) -> Result<Vec<ManifestEntry>, String> {
    let mut entry = archive
        .by_name("manifest.json")
        .map_err(|_| "manifest.json در بسته نیست".to_string())?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return Err("manifest.json غیرعادی بزرگ است — بسته معتبر نیست".to_string());
    }
    let bytes = read_manifest_bytes_capped(&mut entry, MAX_MANIFEST_BYTES)?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "manifest.json مخدوش است".to_string())?;
    if value.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err("این فایل یک بسته‌ی معتبر درس‌پک نیست".to_string());
    }
    if let Some(problem) = manifest_version_problem(&value) {
        return Err(problem);
    }
    let Some(files) = value.get("files").and_then(|f| f.as_array()) else {
        return Err("فهرست فایل‌ها در manifest.json معتبر نیست".to_string());
    };
    if files.len() > MAX_MANIFEST_ENTRIES {
        return Err("فهرست فایل‌ها در manifest.json بیش از حد مجاز است".to_string());
    }

    let mut out = Vec::new();
    for item in files {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let path =
            clean_manifest_text(obj.get("path"), MAX_ENTRY_PATH_CHARS, false).unwrap_or_default();
        let name = clean_manifest_text(obj.get("name"), MAX_ENTRY_NAME_CHARS, false)
            .or_else(|| path.rsplit('/').next().map(str::to_string))
            .unwrap_or_else(|| "file".to_string());
        let mut tags = Vec::new();
        if let Some(arr) = obj.get("tags").and_then(|t| t.as_array()) {
            for v in arr {
                if let Some(tag) = clean_manifest_text(Some(v), MAX_TAG_CHARS, false) {
                    if !tags.contains(&tag) {
                        tags.push(tag);
                    }
                }
                if tags.len() >= MAX_TAGS_PER_ENTRY {
                    break;
                }
            }
        }
        out.push(ManifestEntry {
            name,
            sha256: obj
                .get("sha256")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string(),
            size: obj.get("size").and_then(|s| s.as_i64()).unwrap_or(0),
            subject: clean_manifest_text(obj.get("subject"), MAX_SUBJECT_CHARS, false),
            chapter: clean_manifest_number(obj.get("chapter")),
            lesson: clean_manifest_number(obj.get("lesson")),
            school_year: clean_manifest_text(obj.get("school_year"), MAX_SCHOOL_YEAR_CHARS, false),
            kind: clean_manifest_text(obj.get("kind"), MAX_KIND_CHARS, false),
            tags,
            path,
        });
    }
    Ok(out)
}

/// A manifest text field: real strings and numbers become trimmed,
/// control-free text within the cap; booleans, null and containers
/// are dropped so a crafted manifest never hands the UI a value it
/// cannot render.
fn clean_manifest_text(
    v: Option<&serde_json::Value>,
    cap: usize,
    allow_newline: bool,
) -> Option<String> {
    let raw = match v? {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let text = super::normalize::strip_controls(&raw, allow_newline);
    let text = text.trim().to_string();
    (!text.is_empty() && text.chars().count() <= cap).then_some(text)
}

/// A manifest chapter/lesson number: integers and digit strings
/// within 1..=999 (matching the Python manifest reader); floats and
/// booleans are refused.
fn clean_manifest_number(v: Option<&serde_json::Value>) -> Option<i64> {
    let v = v?;
    let n = match v {
        serde_json::Value::Number(_) => v.as_i64()?,
        serde_json::Value::String(s) => {
            let s = s.trim();
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
                return None;
            }
            s.parse::<i64>().ok()?
        }
        _ => return None,
    };
    (1..=MAX_CHAPTER_OR_LESSON).contains(&n).then_some(n)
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
    // Verify every member against the manifest before extracting
    // anything, so a tampered or corrupt package never lands partly
    // in the library (same verify-first contract as the Python app).
    let verification = verify_archive(&mut archive);
    if !verification.ok {
        return Err(format!(
            "بسته معتبر نیست و وارد نشد: {}",
            verification.problems.join("؛ ")
        ));
    }
    // Whole-archive ceilings from the declared sizes, checked
    // before anything is extracted or stored.
    let (_member_names, member_sizes) = checked_member_names(&mut archive).map_err(err_text)?;
    let archive_total = member_sizes
        .values()
        .fold(0u64, |acc, size| acc.saturating_add(*size));
    let declared_total: u64 = entries
        .iter()
        .filter(|e| e.size >= 0)
        .map(|e| e.size as u64)
        .fold(0u64, |a, b| a.saturating_add(b));
    if declared_total > MAX_PACKAGE_TOTAL_BYTES {
        return Err(err_text("اندازه‌ی مجموع فایل‌های بسته بیش از حد مجاز است"));
    }
    ensure_free_space(files_dir, declared_total.max(archive_total))?;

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
    let mut report = ImportReport::default();
    // Each file is committed on its own (see the claim loop below),
    // so a failure removes only that attempt's temp and claimed
    // paths and is reported per file.
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut extracted_total: u64 = 0;

    for entry in entries {
        let original_name = entry.name.clone();
        if entry.path.is_empty()
            || entry.size < 0
            || manifest_entry_over_bound(&entry)
            || !is_safe_files_member(&entry.path)
            || has_blocked_extension(&original_name)
            || has_blocked_extension(&entry.path)
            || !seen_paths.insert(entry.path.clone())
        {
            report.failed.push(original_name);
            continue;
        }
        let declared_size = u64::try_from(entry.size).unwrap_or(u64::MAX);
        if declared_size > MAX_PACKAGE_TOTAL_BYTES.saturating_sub(extracted_total) {
            report.failed.push(original_name);
            continue;
        }
        if declared_size > MAX_RESTORED_MEMBER_BYTES {
            report.failed.push(original_name);
            continue;
        }
        let tmp_path = files_dir.join(format!(".imp_pkg_tmp_{}", unique_temp_suffix()));
        let extract_result = (|| -> Result<(String, i64), String> {
            let mut member = archive.by_name(&entry.path).map_err(|e| e.to_string())?;
            if member.size() != declared_size {
                return Err(err_text("اندازه‌ی عضو بسته با فهرست نمی‌خواند"));
            }
            let mut out_file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(err_text)?;
            let (digest, written) = extract_member_capped(
                &mut member,
                &mut out_file,
                import_member_cap(declared_size),
            )?;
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

        extracted_total = extracted_total.saturating_add(u64::try_from(written).unwrap_or(0));

        let entry_kind = entry
            .kind
            .as_deref()
            .and_then(db::resolve_kind)
            .map(str::to_string);
        // Merge order (like the Python app): manifest values win, then
        // confident content detection, then the filename heuristic.
        // Computed from the temp file before any transaction, so no
        // lock is held across a sample-text read.
        let stem = super::suggest::stem_of(&original_name);
        let base = super::suggest::suggest_from_filename(stem, &active, &learned);
        let det = if detect {
            let sample = super::detect::sample_text_named(&tmp_path, &original_name);
            super::detect::detect(&sample, stem, &active)
        } else {
            super::detect::Detection::default()
        };
        let det_chapter = det
            .chapter
            .filter(|_| det.field_confidence.get("chapter").copied().unwrap_or(0.0) >= 0.75);
        let det_lesson = det
            .lesson
            .filter(|_| det.field_confidence.get("lesson").copied().unwrap_or(0.0) >= 0.75);
        let det_kind = det
            .kind
            .clone()
            .filter(|_| det.field_confidence.get("kind").copied().unwrap_or(0.0) >= 0.65);
        // Only explicit manifest metadata and confident content
        // detection are stored; filename hints stay pre-fill
        // suggestions for the review dialog (classification-first).
        let final_chapter = entry.chapter.or(det_chapter);
        let final_lesson = entry.lesson.or(det_lesson);
        let final_kind = entry_kind.clone().or(det_kind);
        let suggestion_chapter = final_chapter.or(base.chapter);
        let suggestion_lesson = final_lesson.or(base.lesson);
        let suggestion_kind = final_kind.clone().or_else(|| base.kind.clone());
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

        // Short allocating transaction: duplicate decision plus id
        // allocation above both the catalog maximum and every
        // numeric file prefix on disk. No row is written here, so
        // nothing stands in for the file across the claim below; a
        // concurrent import that took the same id is settled by
        // the destination claim, not by overwriting.
        enum ClaimOutcome {
            Claimed(i64, String, PathBuf),
            Duplicate(String),
            Repair {
                id: i64,
                stored_name: String,
                original_name: String,
                subject: Option<String>,
                chapter: Option<i64>,
                lesson: Option<i64>,
                kind: Option<String>,
                size_bytes: i64,
            },
            Failed,
        }
        enum AllocDecision {
            Claim(i64),
            Duplicate(String),
            Repair {
                id: i64,
                stored_name: String,
                original_name: String,
                subject: Option<String>,
                chapter: Option<i64>,
                lesson: Option<i64>,
                kind: Option<String>,
                size_bytes: i64,
            },
        }
        enum InsertDecision {
            Inserted,
            Duplicate(String),
            Retry,
        }
        let ext = sanitized_extension(&original_name);
        let mut outcome = ClaimOutcome::Failed;
        let mut source_path = tmp_path.clone();
        for _attempt in 0..MAX_CLAIM_ATTEMPTS {
            let decision = (|| -> Result<AllocDecision, String> {
                let tx = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(err_text)?;
                let mut stmt = tx
                    .prepare(
                        "SELECT f.id, f.stored_name, f.original_name, s.name, f.chapter, \
                         f.lesson, f.kind, f.size_bytes FROM files f \
                         LEFT JOIN subjects s ON s.id = f.subject_id \
                         WHERE f.sha256 = ?1 ORDER BY f.id",
                    )
                    .map_err(err_text)?;
                let rows = stmt
                    .query_map(params![sha], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, i64>(7)?,
                        ))
                    })
                    .map_err(err_text)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err_text)?;
                drop(stmt);
                let mut duplicate_of: Option<String> = None;
                let mut repair_target: Option<RepairTarget> = None;
                for (rid, rstored, rorig, rsubject, rchapter, rlesson, rkind, rsize) in &rows {
                    if rstored.is_empty() {
                        // A same-hash placeholder is an import still
                        // in flight; package import never duplicates.
                        duplicate_of = Some(rorig.clone());
                        break;
                    }
                    if !is_plain_stored_name(rstored) {
                        continue;
                    }
                    if stored_bytes_match(files_dir, rstored, *rsize, &sha) {
                        duplicate_of = Some(rorig.clone());
                        break;
                    }
                    if repair_target.is_none() {
                        repair_target = Some(RepairTarget {
                            id: *rid,
                            stored_name: rstored.clone(),
                            original_name: rorig.clone(),
                            subject: rsubject.clone(),
                            chapter: *rchapter,
                            lesson: *rlesson,
                            kind: rkind.clone(),
                            size_bytes: *rsize,
                        });
                    }
                }
                if let Some(duplicate_of) = duplicate_of {
                    tx.execute(
                        "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                         VALUES (?1, ?2, ?3, ?4)",
                        params![now_iso(), sha, written, original_name],
                    )
                    .map_err(err_text)?;
                    tx.commit().map_err(err_text)?;
                    return Ok(AllocDecision::Duplicate(duplicate_of));
                }
                if let Some(target) = repair_target {
                    tx.commit().map_err(err_text)?;
                    return Ok(AllocDecision::Repair {
                        id: target.id,
                        stored_name: target.stored_name,
                        original_name: target.original_name,
                        subject: target.subject,
                        chapter: target.chapter,
                        lesson: target.lesson,
                        kind: target.kind,
                        size_bytes: target.size_bytes,
                    });
                }
                let id = next_free_file_id(&tx, files_dir)?;
                tx.commit().map_err(err_text)?;
                Ok(AllocDecision::Claim(id))
            })();
            let id = match decision {
                Err(_) => break,
                Ok(AllocDecision::Duplicate(dup)) => {
                    outcome = ClaimOutcome::Duplicate(dup);
                    break;
                }
                Ok(AllocDecision::Repair {
                    id,
                    stored_name,
                    original_name,
                    subject,
                    chapter,
                    lesson,
                    kind,
                    size_bytes,
                }) => {
                    outcome = ClaimOutcome::Repair {
                        id,
                        stored_name,
                        original_name,
                        subject,
                        chapter,
                        lesson,
                        kind,
                        size_bytes,
                    };
                    break;
                }
                Ok(AllocDecision::Claim(id)) => id,
            };
            let stored_name = format!("{id:06}{ext}");
            let dest_path = files_dir.join(&stored_name);
            // Claim the destination without overwriting: only the
            // attempt that claims the name owns the path. The claimed
            // path becomes the source for a later retry, so the bytes
            // survive a lost insert; a retry that lands on the same
            // name is already at its destination.
            if source_path != dest_path {
                match claim_move_package(&source_path, &dest_path) {
                    Ok(()) => {
                        source_path = dest_path.clone();
                    }
                    Err(ClaimFailure::AlreadyExists) => continue,
                    Err(ClaimFailure::Other(_)) => break,
                }
            }
            if sync_file_and_parent(&dest_path).is_err() {
                let _ = std::fs::remove_file(&dest_path);
                break;
            }

            // Short inserting transaction: the duplicate/repair
            // decision runs again under the write lock, so two
            // imports of the same bytes cannot both insert. When the
            // allocated id was taken by another writer in between,
            // the claimed path stays as the source and allocation
            // runs again for a fresh id.
            let insert_outcome: Result<InsertDecision, String> = (|| {
                let tx = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(err_text)?;
                let mut stmt = tx
                    .prepare(
                        "SELECT stored_name, original_name, size_bytes FROM files \
                         WHERE sha256 = ?1 ORDER BY id",
                    )
                    .map_err(err_text)?;
                let rows = stmt
                    .query_map(params![sha], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    })
                    .map_err(err_text)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err_text)?;
                drop(stmt);
                let mut duplicate_of: Option<String> = None;
                let mut missing_row = false;
                for (rstored, rorig, rsize) in &rows {
                    if rstored.is_empty() {
                        duplicate_of = Some(rorig.clone());
                        break;
                    }
                    if !is_plain_stored_name(rstored) {
                        continue;
                    }
                    if stored_bytes_match(files_dir, rstored, *rsize, &sha) {
                        duplicate_of = Some(rorig.clone());
                        break;
                    }
                    missing_row = true;
                }
                if let Some(name) = duplicate_of {
                    tx.execute(
                        "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                         VALUES (?1, ?2, ?3, ?4)",
                        params![now_iso(), sha, written, original_name],
                    )
                    .map_err(err_text)?;
                    tx.commit().map_err(err_text)?;
                    return Ok(InsertDecision::Duplicate(name));
                }
                if missing_row {
                    return Ok(InsertDecision::Retry);
                }
                tx.execute(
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
                        entry.school_year.clone(),
                        final_kind.clone(),
                    ],
                )
                .map_err(err_text)?;
                tx.commit().map_err(err_text)?;
                Ok(InsertDecision::Inserted)
            })();
            match insert_outcome {
                Ok(InsertDecision::Inserted) => {
                    outcome = ClaimOutcome::Claimed(id, stored_name, dest_path);
                    break;
                }
                Ok(InsertDecision::Duplicate(duplicate_of)) => {
                    outcome = ClaimOutcome::Duplicate(duplicate_of);
                    break;
                }
                Ok(InsertDecision::Retry) => continue,
                Err(e) if insert_conflict_is_pk(&e) => {
                    continue;
                }
                Err(_) => {
                    outcome = ClaimOutcome::Failed;
                    break;
                }
            }
        }
        match outcome {
            ClaimOutcome::Claimed(id, _stored_name, _dest_path) => {
                report.imported.push(ImportSuggestion {
                    file_id: id,
                    subject: suggestion_subject,
                    chapter: suggestion_chapter,
                    lesson: suggestion_lesson,
                    kind: suggestion_kind,
                    tags: entry.tags.clone(),
                    subject_confidence: suggestion_confidence,
                    source: suggestion_source,
                });
            }
            ClaimOutcome::Duplicate(duplicate_of) => {
                let _ = std::fs::remove_file(&source_path);
                report.skipped.push(SkippedDuplicate {
                    name: original_name,
                    duplicate_of,
                    existing_id: None,
                });
            }
            ClaimOutcome::Repair {
                id,
                stored_name,
                original_name: repair_original_name,
                subject,
                chapter,
                lesson,
                kind,
                size_bytes,
            } => {
                let dest = files_dir.join(&stored_name);
                match heal_corrupt_stored(&source_path, &dest, size_bytes, &sha) {
                    Ok(true) => {}
                    Ok(false) => {
                        let _ = std::fs::remove_file(&source_path);
                        report.skipped.push(SkippedDuplicate {
                            name: original_name,
                            duplicate_of: repair_original_name,
                            existing_id: Some(id),
                        });
                        continue;
                    }
                    Err(_) => {
                        let _ = std::fs::remove_file(&source_path);
                        report.failed.push(original_name);
                        continue;
                    }
                }
                if sync_file_and_parent(&dest).is_err() {
                    let _ = std::fs::remove_file(&dest);
                    report.failed.push(original_name);
                } else {
                    match conn.execute(
                        "UPDATE files SET available = 1 WHERE id = ?1 AND stored_name = ?2",
                        params![id, stored_name],
                    ) {
                        Ok(1) => {
                            report.imported.push(ImportSuggestion {
                                file_id: id,
                                subject,
                                chapter,
                                lesson,
                                kind,
                                tags: Vec::new(),
                                subject_confidence: None,
                                source: None,
                            });
                        }
                        _ => {
                            let _ = std::fs::remove_file(&dest);
                            report.failed.push(original_name);
                        }
                    }
                }
            }
            ClaimOutcome::Failed => {
                let _ = std::fs::remove_file(&source_path);
                report.failed.push(original_name);
            }
        }
    }

    // Rows are committed per file above, so a logging failure
    // after any change does not undo them; it is an error only
    // when nothing was imported or skipped.
    let log_result = db::log(
        conn,
        "import_package",
        &format!("{} files", report.imported.len()),
    );
    if let Err(e) = log_result {
        if report.imported.is_empty() && report.skipped.is_empty() {
            return Err(err_text(e));
        }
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
/// members. Linked folders are not entered, linked entries are
/// never copied as content, and anything present but not shipped
/// is reported in `missing` instead of being dropped silently.
fn push_flat_folder_extras(
    disk_dir: &Path,
    arc_prefix: &str,
    extras: &mut Vec<(String, ExtraSource)>,
    missing: &mut Vec<String>,
) {
    let Ok(md) = std::fs::symlink_metadata(disk_dir) else {
        return;
    };
    let arc_dir = arc_prefix.trim_end_matches('/').to_string();
    if md.file_type().is_symlink() || !md.is_dir() {
        missing.push(arc_dir);
        return;
    }
    let Ok(read) = std::fs::read_dir(disk_dir) else {
        missing.push(arc_dir);
        return;
    };
    let mut entries: Vec<_> = read.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let arc = format!("{arc_prefix}{name}");
        if !is_plain_stored_name(&name) {
            missing.push(arc);
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            missing.push(arc);
            continue;
        };
        if !file_type.is_file() {
            missing.push(arc);
            continue;
        }
        extras.push((arc, ExtraSource::File(entry.path())));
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
    // The snapshot lives in a freshly claimed directory inside the
    // library folder (never in a shared temp location), and the
    // directory is removed on every path below. Claiming by
    // creating the directory reserves the name atomically; the
    // snapshot file itself is created inside it by VACUUM INTO.
    std::fs::create_dir_all(lib.root()).map_err(err_text)?;
    let mut snapshot: Option<PathBuf> = None;
    for _attempt in 0..16 {
        let dir = lib
            .root()
            .join(format!(".darspack-snapshot-{}", unique_temp_suffix()));
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                snapshot = Some(dir.join("snapshot.db"));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(err_text(e)),
        }
    }
    let snapshot = snapshot.ok_or_else(|| err_text("نام موقت برای عکس فهرست گرفته نشد"))?;

    let snapshot_result = (|| -> Result<ExportInfo, String> {
        {
            let conn = lib.connect()?;
            lib.reconcile_available(&conn)?;
            let escaped = snapshot.to_string_lossy().replace('\'', "''");
            conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))
                .map_err(err_text)?;
        }
        sync_file_and_parent(&snapshot).map_err(err_text)?;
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
            (
                "catalog.db".to_string(),
                ExtraSource::File(snapshot.clone()),
            ),
            (
                "RESTORE-راهنما.txt".to_string(),
                ExtraSource::Bytes(RESTORE_GUIDE.as_bytes().to_vec()),
            ),
        ];
        let mut missing_extras: Vec<String> = Vec::new();
        push_flat_folder_extras(
            &files_dir.join(".trash"),
            "files/.trash/",
            &mut extras,
            &mut missing_extras,
        );
        push_flat_folder_extras(
            &files_dir.join(".trash_meta"),
            "files/.trash_meta/",
            &mut extras,
            &mut missing_extras,
        );
        for name in FEEDBACK_MEMBER_NAMES {
            let path = lib.root().join(name);
            match std::fs::symlink_metadata(&path) {
                Ok(md) if md.is_file() => {
                    extras.push((name.to_string(), ExtraSource::File(path)));
                }
                Ok(_) => missing_extras.push(name.to_string()),
                Err(_) => {}
            }
        }
        export_with_extras(
            &snap_conn,
            &files_dir,
            &ids,
            out_path,
            &extras,
            ExportOptions {
                stored_names: true,
                skip_missing: true,
                sync_catalog_hashes: true,
                extra_missing: missing_extras,
            },
        )
    })();

    if let Some(dir) = snapshot.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
    snapshot_result
}

/// Remove only the paths tracked during an extraction attempt:
/// tracked files first, then tracked directories deepest first.
/// A directory that gained other content is left in place.
fn cleanup_tracked(created: &[PathBuf]) {
    for path in created {
        let _ = std::fs::remove_file(path);
    }
    for path in created.iter().rev() {
        let _ = std::fs::remove_dir(path);
    }
}

/// Refuse when any existing component of `dir` below `dest_dir` is
/// a symbolic link, so extraction never writes through one.
fn reject_symlink_components(dest_dir: &Path, dir: &Path) -> Result<(), String> {
    let Ok(rel) = dir.strip_prefix(dest_dir) else {
        return Ok(());
    };
    let mut current = dest_dir.to_path_buf();
    for part in rel.components() {
        current.push(part.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(md) if md.file_type().is_symlink() => {
                return Err(err_text("مسیر مقصد پیوند است"));
            }
            Ok(md) if !md.is_dir() => {
                return Err(err_text("مسیر مقصد نامعتبر است"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Create `dir`, refusing symbolic-link components below `dest_dir`
/// before and after creation, and track every directory that this
/// call brought into being.
fn ensure_dir_tracked(
    dest_dir: &Path,
    dir: &Path,
    created: &mut Vec<PathBuf>,
) -> Result<(), String> {
    reject_symlink_components(dest_dir, dir)?;
    let mut missing: Vec<PathBuf> = Vec::new();
    let mut current = Some(dir);
    while let Some(path) = current {
        if path.as_os_str().is_empty() || std::fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path.to_path_buf());
        current = path.parent();
    }
    std::fs::create_dir_all(dir).map_err(err_text)?;
    reject_symlink_components(dest_dir, dir)?;
    for path in missing.into_iter().rev() {
        let fresh = std::fs::symlink_metadata(&path)
            .map(|md| md.is_dir() && !md.file_type().is_symlink())
            .unwrap_or(false);
        if fresh && !created.contains(&path) {
            created.push(path);
        }
    }
    Ok(())
}

/// Restore a backup ZIP into an empty destination folder: verifies the
/// package first, then extracts `catalog.db` + `files/…`. Member names
/// are accepted only in known shapes (`catalog.db`, plain single
/// components under `files/`, trash members, feedback files); any
/// other shape aborts the restore and removes what was extracted.
/// A package without a `catalog.db` member is refused before the
/// destination is touched. The caller points the app's library
/// setting at the result.
/// Returns how many library files were extracted.
pub fn restore_backup(zip_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    fn unsafe_err(name: &str) -> String {
        format!("مسیر ناامن در بسته: {name}")
    }

    // Pre-flight and verification, before the destination is
    // touched, over the same archive handle used for extraction:
    // the archive must respect the whole-archive ceilings and must
    // carry a catalog member. A plain package has no catalog to
    // restore, so switching to its folder would open an empty
    // library.
    let file = std::fs::File::open(zip_path).map_err(err_text)?;
    let mut archive = zip::ZipArchive::new(file).map_err(err_text)?;
    let (names, sizes) = checked_member_names(&mut archive).map_err(err_text)?;
    if !names.iter().any(|n| n == "catalog.db") {
        return Err(err_text(
            "این فایل یک بسته‌ی معمولی است و catalog.db ندارد؛ فقط پشتیبان کامل کتابخانه بازیابی می‌شود",
        ));
    }

    let report = verify_archive(&mut archive);
    if !report.ok {
        return Err(format!("بسته بررسی نشد: {}", report.problems.join("؛ ")));
    }
    let needed = sizes
        .values()
        .fold(0u64, |acc, size| acc.saturating_add(*size));
    ensure_free_space(dest_dir, needed)?;
    let dest_existed = dest_dir.exists();
    if dest_existed {
        let mut entries = std::fs::read_dir(dest_dir).map_err(err_text)?;
        if entries.next().is_some() {
            return Err("پوشه‌ی مقصد خالی نیست".to_string());
        }
    }
    let mut created: Vec<PathBuf> = Vec::new();
    if let Err(e) = ensure_dir_tracked(dest_dir, &dest_dir.join("files"), &mut created) {
        cleanup_tracked(&created);
        return Err(e);
    }
    let manifest_entries: HashMap<String, (i64, String)> =
        match read_manifest_entries_from_archive(&mut archive) {
            Ok(entries) => entries
                .into_iter()
                .map(|e| (e.path, (e.size, e.sha256)))
                .collect(),
            Err(e) => {
                cleanup_tracked(&created);
                return Err(e);
            }
        };
    let cap_for = |name: &str| -> u64 {
        manifest_entries
            .get(name)
            .and_then(|(s, _sha)| u64::try_from(*s).ok())
            .map(|s| s.min(MAX_RESTORED_MEMBER_BYTES))
            .unwrap_or(MAX_RESTORED_MEMBER_BYTES)
    };
    let mut count = 0usize;
    let mut restored_total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(e) => {
                cleanup_tracked(&created);
                return Err(err_text(e));
            }
        };
        let name = match entry.name() {
            Ok(name) => name.into_owned(),
            Err(e) => {
                cleanup_tracked(&created);
                return Err(err_text(e));
            }
        };
        if name.ends_with('/') {
            match name.as_str() {
                "files/" | "files/.trash/" | "files/.trash_meta/" => continue,
                _ => {
                    cleanup_tracked(&created);
                    return Err(unsafe_err(&name));
                }
            }
        }
        if name.contains('\\') || name.contains(':') || name.starts_with('/') {
            cleanup_tracked(&created);
            return Err(unsafe_err(&name));
        }
        let (target, cap, is_library_file) = if name == "catalog.db" {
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
                cleanup_tracked(&created);
                return Err(unsafe_err(&name));
            }
            (
                dest_dir.join("files").join(".trash").join(rest),
                cap_for(&name),
                false,
            )
        } else if let Some(rest) = name.strip_prefix("files/.trash_meta/") {
            if !is_plain_stored_name(rest) {
                cleanup_tracked(&created);
                return Err(unsafe_err(&name));
            }
            (
                dest_dir.join("files").join(".trash_meta").join(rest),
                cap_for(&name),
                false,
            )
        } else if let Some(rest) = name.strip_prefix("files/") {
            if rest == ".trash" || rest == ".trash_meta" || !is_plain_stored_name(rest) {
                cleanup_tracked(&created);
                return Err(unsafe_err(&name));
            }
            (dest_dir.join("files").join(rest), cap_for(&name), true)
        } else {
            cleanup_tracked(&created);
            return Err(unsafe_err(&name));
        };
        let effective_cap = cap.min(MAX_PACKAGE_TOTAL_BYTES.saturating_sub(restored_total));
        if entry.size() > effective_cap {
            cleanup_tracked(&created);
            return Err(err_text("عضو پشتیبان از اندازه‌ی مجاز بزرگ‌تر است"));
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = ensure_dir_tracked(dest_dir, parent, &mut created) {
                cleanup_tracked(&created);
                return Err(e);
            }
            if let Err(e) = reject_symlink_components(dest_dir, parent) {
                cleanup_tracked(&created);
                return Err(e);
            }
        }
        let mut out = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(f) => f,
            Err(e) => {
                cleanup_tracked(&created);
                return Err(err_text(e));
            }
        };
        created.push(target.clone());
        match extract_member_capped(&mut entry, &mut out, effective_cap) {
            Ok((digest, written_now)) => {
                if let Err(e) = out.sync_all() {
                    drop(out);
                    cleanup_tracked(&created);
                    return Err(err_text(e));
                }
                if let Some((manifest_size, manifest_sha)) = manifest_entries.get(&name) {
                    let expected_size = u64::try_from(*manifest_size).unwrap_or(u64::MAX);
                    if written_now != expected_size || !digest.eq_ignore_ascii_case(manifest_sha) {
                        drop(out);
                        cleanup_tracked(&created);
                        return Err("استخراج پشتیبان ناموفق بود".to_string());
                    }
                }
                drop(out);
                if let Err(e) = sync_file_and_parent(&target) {
                    cleanup_tracked(&created);
                    return Err(e);
                }
                restored_total = restored_total.saturating_add(written_now);
            }
            Err(_) => {
                drop(out);
                cleanup_tracked(&created);
                return Err("استخراج پشتیبان ناموفق بود".to_string());
            }
        }
        if is_library_file {
            count += 1;
        }
    }
    for path in &created {
        let is_dir = std::fs::symlink_metadata(path)
            .map(|md| md.is_dir() && !md.file_type().is_symlink())
            .unwrap_or(false);
        if is_dir {
            if let Err(e) = sync_dir(path) {
                cleanup_tracked(&created);
                return Err(e);
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;

    fn setup(label: &str) -> (PathBuf, Library, rusqlite::Connection) {
        let base =
            std::env::temp_dir().join(format!("darspack-pkgtest-{label}-{}", unique_temp_suffix()));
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
                let name = entry.name().unwrap().into_owned();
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
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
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
        let again =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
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
            let base = std::env::temp_dir()
                .join(format!("darspack-pkgslips-{idx}-{}", unique_temp_suffix()));
            std::fs::create_dir_all(&base).unwrap();
            let data = b"evil-bytes".to_vec();
            let zip_path = base.join("crafted.zip");
            write_package_zip(
                &zip_path,
                &[(arc.to_string(), data.clone())],
                serde_json::json!([package_entry("evil.txt", arc, &data, None, None)]),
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
        // A size mismatch is a verification failure: verify-first
        // refuses the whole package before extracting anything.
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &big_zip, false).is_err());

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
        let report3 =
            import_package(&mut conn2, &lib2.root().join("files"), &exe_zip, false).unwrap();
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
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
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
    fn import_accepts_python_compatible_metadata_and_verifies_first() {
        let (base, _lib, _conn) = setup("pkgcompat");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = b"chapter-999-note".to_vec();
        let zip_path = base.join("compat.zip");
        write_package_zip(
            &zip_path,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([{
                "name": "note.txt",
                "path": "files/001 - note.txt",
                "sha256": sha256_hex(&data),
                "size": data.len(),
                "chapter": "999",
                "lesson": 999,
                "school_year": "1405-1406",
                "tags": ["مفید", {"bad": 1}, true, "مفید"],
            }]),
        );
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].chapter, Some(999));
        assert_eq!(report.imported[0].lesson, Some(999));
        assert_eq!(report.imported[0].tags, vec!["مفید".to_string()]);
        let (chapter, year): (Option<i64>, Option<String>) = conn2
            .query_row(
                "SELECT chapter, school_year FROM files WHERE id = ?1",
                params![report.imported[0].file_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(chapter, Some(999));
        assert_eq!(year.as_deref(), Some("1405-1406"));

        // Tampering with the member bytes must refuse the whole
        // package before anything is extracted or stored.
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
                let name = entry.name().unwrap().into_owned();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                if name.starts_with("files/") {
                    bytes[0] ^= 0xFF;
                }
                writer.start_file(&name, options).unwrap();
                writer.write_all(&bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        let lib3 = Library::new(base.join("library3"));
        let mut conn3 = lib3.connect().unwrap();
        assert!(import_package(&mut conn3, &lib3.root().join("files"), &tampered, false).is_err());
        assert_eq!(lib3.summary(&conn3).unwrap().total, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_skips_directory_at_first_generated_name() {
        let (base, _lib, _conn) = setup("renamefail");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        // A directory at the first generated stored name must not
        // wedge the import: allocation moves past it, the folder
        // itself stays untouched, and no temp file is left behind.
        let blocking = lib2.root().join("files").join("000001.txt");
        std::fs::create_dir_all(&blocking).unwrap();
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
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert!(report.failed.is_empty(), "failed: {:?}", report.failed);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].file_id, 2);
        assert_eq!(lib2.summary(&conn2).unwrap().total, 1);
        assert!(blocking.is_dir(), "the blocking directory must stay");
        for entry in std::fs::read_dir(lib2.root().join("files"))
            .unwrap()
            .flatten()
        {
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
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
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

    #[test]
    fn restore_refuses_plain_package_without_catalog() {
        let (base, _lib, _conn) = setup("plainrestore");
        let data = b"plain-bytes".to_vec();
        let zip_path = base.join("plain.zip");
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
        // The plain package itself verifies, but it is not a backup.
        assert!(verify_package(&zip_path).ok);
        let dest = base.join("restored");
        let err = restore_backup(&zip_path, &dest).unwrap_err();
        assert!(err.contains("catalog.db"), "err: {err}");
        assert!(!dest.exists(), "destination must stay untouched");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_flags_corrupt_catalog_member() {
        let (base, _lib, _conn) = setup("badcatalog");
        let zip_path = base.join("badcat.zip");
        write_package_zip(
            &zip_path,
            &[("catalog.db".to_string(), b"not a database".to_vec())],
            serde_json::json!([]),
        );
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("catalog.db")),
            "problems: {:?}",
            report.problems
        );
        let dest = base.join("restored");
        assert!(restore_backup(&zip_path, &dest).is_err());
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_rejects_bad_catalog_references_and_bounds() {
        let (base, lib, conn) = setup("badcatalogrefs");
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "UPDATE files SET subject_id = 999999, note = ?1 \
             WHERE id = (SELECT MIN(id) FROM files)",
            params!["x".repeat(6000)],
        )
        .unwrap();
        let zip_path = base.join("tampered-catalog.zip");
        backup_library(&lib, &zip_path).unwrap();
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("ارجاع")),
            "problems: {:?}",
            report.problems
        );
        assert!(
            report.problems.iter().any(|p| p.contains("محدوده")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_refuses_newer_catalog_before_touching_dest() {
        let (base, lib, _conn) = setup("newercat");
        let catalog_copy = base.join("newer.db");
        std::fs::copy(lib.root().join("catalog.db"), &catalog_copy).unwrap();
        {
            let conn = rusqlite::Connection::open(&catalog_copy).unwrap();
            conn.execute_batch(&format!(
                "PRAGMA user_version = {};",
                super::super::db::SCHEMA_VERSION + 97
            ))
            .unwrap();
        }
        let catalog_bytes = std::fs::read(&catalog_copy).unwrap();
        let zip_path = base.join("newer.zip");
        write_package_zip(
            &zip_path,
            &[("catalog.db".to_string(), catalog_bytes)],
            serde_json::json!([]),
        );
        let dest = base.join("restored");
        let err = restore_backup(&zip_path, &dest).unwrap_err();
        assert!(err.contains("catalog.db"), "err: {err}");
        assert!(!dest.exists(), "destination must stay untouched");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_total_cap_and_duplicate_path_refused() {
        let (base, _lib, _conn) = setup("totalcap");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = b"some-bytes".to_vec();

        // Declared total past the ceiling: refused before extraction.
        let big_zip = base.join("big.zip");
        write_package_zip(
            &big_zip,
            &[("files/001 - a.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "a.txt",
                "files/001 - a.txt",
                &data,
                None,
                Some(MAX_PACKAGE_TOTAL_BYTES as i64 + 1),
            )]),
        );
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &big_zip, false).is_err());
        assert_eq!(lib2.summary(&conn2).unwrap().total, 0);

        // Duplicate manifest path: verify-first refuses the package
        // before any member is extracted.
        let dup_zip = base.join("dup.zip");
        write_package_zip(
            &dup_zip,
            &[("files/001 - a.txt".to_string(), data.clone())],
            serde_json::json!([
                package_entry("a.txt", "files/001 - a.txt", &data, None, None),
                package_entry("b.txt", "files/001 - a.txt", &data, None, None),
            ]),
        );
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &dup_zip, false).is_err());
        assert_eq!(lib2.summary(&conn2).unwrap().total, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn export_never_overwrites_existing_destination() {
        let (base, lib, conn) = setup("nooverwrite");
        let files = lib.list_files(&conn).unwrap();
        let ids: Vec<i64> = files.iter().map(|f| f.id).collect();
        let zip_path = base.join("pkg.zip");
        std::fs::write(&zip_path, b"sentinel").unwrap();
        let result = export_package(
            &conn,
            &lib.root().join("files"),
            &ids,
            &zip_path,
            false,
            false,
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read(&zip_path).unwrap(), b"sentinel");

        let backup_path = base.join("backup.zip");
        std::fs::write(&backup_path, b"sentinel").unwrap();
        assert!(backup_library(&lib, &backup_path).is_err());
        assert_eq!(std::fs::read(&backup_path).unwrap(), b"sentinel");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_traversal_entry_path_goes_to_failed() {
        let (base, _lib, _conn) = setup("traversalentry");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = b"evil-bytes".to_vec();
        let zip_path = base.join("evil.zip");
        write_package_zip(
            &zip_path,
            &[("files/sub/evil.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "evil.txt",
                "files/sub/evil.txt",
                &data,
                None,
                None
            )]),
        );
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).is_err());
        assert!(!lib2.root().join("files").join("sub").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn oversized_manifest_metadata_is_rejected() {
        let (base, _lib, _conn) = setup("bigmeta");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = b"meta-bytes".to_vec();

        let mut entry = package_entry("note.txt", "files/001 - note.txt", &data, None, None);
        entry["subject"] = serde_json::json!("س".repeat(MAX_SUBJECT_CHARS + 1));
        let zip_path = base.join("meta.zip");
        write_package_zip(
            &zip_path,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([entry]),
        );
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).is_err());
        assert!(!verify_package(&zip_path).ok);

        let long_name = format!("{}.txt", "a".repeat(MAX_ENTRY_NAME_CHARS));
        let zip_path2 = base.join("meta2.zip");
        write_package_zip(
            &zip_path2,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                &long_name,
                "files/001 - note.txt",
                &data,
                None,
                None
            )]),
        );
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &zip_path2, false).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_leaves_blocking_directory_intact() {
        let (base, _lib, _conn) = setup("claimfail");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        // A directory at the first generated stored name: the
        // import claims a later name instead, and what is already
        // there is neither removed nor overwritten.
        let blocking = lib2.root().join("files").join("000001.txt");
        std::fs::create_dir_all(&blocking).unwrap();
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
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert!(report.failed.is_empty(), "failed: {:?}", report.failed);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].file_id, 2);
        assert!(blocking.is_dir());
        assert_eq!(
            std::fs::read_dir(&blocking).unwrap().count(),
            0,
            "the blocking directory must stay empty and untouched"
        );
        for entry in std::fs::read_dir(lib2.root().join("files"))
            .unwrap()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".imp_pkg_tmp_"), "leftover temp: {name}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn backup_reports_missing_extras() {
        let (base, lib, _conn) = setup("missingextras");
        // A directory where a trash file would be, and a directory
        // where a feedback file would be: neither can ship, and
        // both must be reported instead of dropped silently.
        std::fs::create_dir_all(lib.root().join("files").join(".trash").join("000009.pdf"))
            .unwrap();
        std::fs::create_dir_all(lib.root().join("feedback.jsonl")).unwrap();
        let backup_path = base.join("backup.zip");
        let info = backup_library(&lib, &backup_path).unwrap();
        assert!(
            info.missing.iter().any(|m| m == "files/.trash/000009.pdf"),
            "missing: {:?}",
            info.missing
        );
        assert!(
            info.missing.iter().any(|m| m == "feedback.jsonl"),
            "missing: {:?}",
            info.missing
        );
        assert_eq!(info.missing_count, info.missing.len());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn manifest_reader_rejects_stream_past_cap() {
        let mut lying = std::io::Cursor::new(vec![b'x'; 32]);
        assert!(read_manifest_bytes_capped(&mut lying, 8).is_err());
        let mut exact = std::io::Cursor::new(vec![b'x'; 8]);
        assert_eq!(read_manifest_bytes_capped(&mut exact, 8).unwrap().len(), 8);
        let mut small = std::io::Cursor::new(b"abc".to_vec());
        assert_eq!(
            read_manifest_bytes_capped(&mut small, 8).unwrap(),
            b"abc".to_vec()
        );
    }

    #[test]
    fn verify_rejects_duplicate_manifest_path() {
        let (base, lib, _conn) = setup("dupmanifest");
        let data = b"some-bytes".to_vec();
        let catalog_bytes = std::fs::read(lib.root().join("catalog.db")).unwrap();
        let zip_path = base.join("dup.zip");
        write_package_zip(
            &zip_path,
            &[
                ("catalog.db".to_string(), catalog_bytes),
                ("files/001 - a.txt".to_string(), data.clone()),
            ],
            serde_json::json!([
                package_entry("a.txt", "files/001 - a.txt", &data, None, None),
                package_entry("b.txt", "files/001 - a.txt", &data, None, None),
            ]),
        );
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("تکراری") && p.contains("files/001 - a.txt")),
            "problems: {:?}",
            report.problems
        );
        let dest = base.join("restored");
        let err = restore_backup(&zip_path, &dest).unwrap_err();
        assert!(err.contains("تکراری"), "err: {err}");
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    fn catalog_with_rows(base: &Path, label: &str, insert_sql: &str) -> Vec<u8> {
        let lib0 = Library::new(base.join(format!("craft-{label}")));
        let conn0 = lib0.connect().unwrap();
        if !insert_sql.is_empty() {
            conn0.execute_batch(insert_sql).unwrap();
        }
        conn0
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        drop(conn0);
        std::fs::read(lib0.db_path()).unwrap()
    }

    fn row_insert(id: i64, stored: &str, size: i64, sha: &str, available: i64) -> String {
        format!(
            "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
             sha256, imported_at, available) VALUES ({id}, '{stored}', 'note.txt', \
             'note', {size}, '{sha}', '2026-01-01T00:00:00', {available});"
        )
    }

    #[test]
    fn catalog_manifest_cross_check_refuses_mismatches() {
        let (base, _lib, _conn) = setup("catalogcross");
        let data = b"note-body".to_vec();
        let data_sha = sha256_hex(&data);
        let other_sha = sha256_hex(b"other-body");
        let size = data.len() as i64;

        // Empty catalog carrying a plain-package-shaped manifest.
        let empty_catalog = catalog_with_rows(&base, "empty", "");
        let zip_empty = base.join("emptycat.zip");
        write_package_zip(
            &zip_empty,
            &[
                ("catalog.db".to_string(), empty_catalog),
                ("files/001 - note.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/001 - note.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_empty);
        assert!(!report.ok);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("در کاتالوگ نیست")),
            "problems: {:?}",
            report.problems
        );
        let dest_empty = base.join("restored-empty");
        assert!(restore_backup(&zip_empty, &dest_empty).is_err());
        assert!(!dest_empty.exists());

        // Catalog row points at a stored name absent from the manifest.
        let absent_catalog = catalog_with_rows(
            &base,
            "absent",
            &row_insert(1, "000777.txt", size, &data_sha, 1),
        );
        let zip_absent = base.join("absent.zip");
        write_package_zip(
            &zip_absent,
            &[
                ("catalog.db".to_string(), absent_catalog),
                ("files/000001.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_absent);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("000777")),
            "problems: {:?}",
            report.problems
        );

        // Same stored name, different bytes in the manifest.
        let drift_catalog = catalog_with_rows(
            &base,
            "drift",
            &row_insert(1, "000001.txt", size, &other_sha, 1),
        );
        let zip_drift = base.join("drift.zip");
        write_package_zip(
            &zip_drift,
            &[
                ("catalog.db".to_string(), drift_catalog),
                ("files/000001.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_drift);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("نمی‌خواند")),
            "problems: {:?}",
            report.problems
        );

        // Two catalog claims for one stored name.
        let dup_sql = format!(
            "{}{}",
            row_insert(1, "000001.txt", size, &data_sha, 1),
            row_insert(2, "000001.txt", size, &data_sha, 1)
        );
        let dup_catalog = catalog_with_rows(&base, "dupstored", &dup_sql);
        let zip_dup = base.join("dupstored.zip");
        write_package_zip(
            &zip_dup,
            &[
                ("catalog.db".to_string(), dup_catalog),
                ("files/000001.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_dup);
        assert!(!report.ok);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("تکراری در کاتالوگ")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn backup_with_unavailable_row_restores() {
        let (base, _lib, _conn) = setup("catalogmissingrow");
        let data = b"note-body".to_vec();
        let data_sha = sha256_hex(&data);
        let size = data.len() as i64;
        let sql = format!(
            "{}{}",
            row_insert(1, "000001.txt", size, &data_sha, 1),
            row_insert(2, "000002.txt", size, &data_sha, 0)
        );
        let catalog = catalog_with_rows(&base, "missingrow", &sql);
        let zip_path = base.join("missingrow.zip");
        write_package_zip(
            &zip_path,
            &[
                ("catalog.db".to_string(), catalog),
                ("files/000001.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_path);
        assert!(report.ok, "problems: {:?}", report.problems);
        let dest = base.join("restored");
        assert_eq!(restore_backup(&zip_path, &dest).unwrap(), 1);
        assert!(dest.join("catalog.db").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn backup_reconciles_missing_file_before_snapshot() {
        let (base, lib, conn) = setup("backupreconcile");
        let files = lib.list_files(&conn).unwrap();
        std::fs::remove_file(lib.root().join("files").join(&files[0].stored_name)).unwrap();
        drop(conn);
        let backup_path = base.join("backup.zip");
        let info = backup_library(&lib, &backup_path).unwrap();
        assert_eq!(info.count, files.len() - 1);
        let report = verify_package(&backup_path);
        assert!(report.ok, "problems: {:?}", report.problems);
        let dest = base.join("restored");
        assert_eq!(restore_backup(&backup_path, &dest).unwrap(), info.count);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn catalog_with_extra_database_object_is_refused() {
        let (base, _lib, _conn) = setup("catalogtrigger");
        let data = b"note-body".to_vec();
        let data_sha = sha256_hex(&data);
        let size = data.len() as i64;
        let sql = format!(
            "{}CREATE TRIGGER extra_check AFTER INSERT ON files BEGIN SELECT 1; END;",
            row_insert(1, "000001.txt", size, &data_sha, 1)
        );
        let catalog = catalog_with_rows(&base, "trigger", &sql);
        let zip_path = base.join("trigger.zip");
        write_package_zip(
            &zip_path,
            &[
                ("catalog.db".to_string(), catalog),
                ("files/000001.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("catalog.db")),
            "problems: {:?}",
            report.problems
        );
        let dest = base.join("restored");
        assert!(restore_backup(&zip_path, &dest).is_err());
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn catalog_with_mistyped_file_columns_is_refused() {
        let (base, _lib, _conn) = setup("catalogtypes");
        let data = b"note-body".to_vec();
        let data_sha = sha256_hex(&data);
        let sql = format!(
            "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
             sha256, imported_at, available) VALUES (1, '000001.txt', 'note.txt', \
             'note', 'bad', '{data_sha}', '2026-01-01T00:00:00', 1);"
        );
        let catalog = catalog_with_rows(&base, "types", &sql);
        let zip_path = base.join("types.zip");
        write_package_zip(
            &zip_path,
            &[
                ("catalog.db".to_string(), catalog),
                ("files/000001.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("catalog.db") && p.contains("نوع ستون")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_json_members_are_refused() {
        let (base, lib, mut conn) = setup("badjson");
        let files = lib.list_files(&conn).unwrap();
        lib.delete_files(&mut conn, &[files[0].id]).unwrap();
        std::fs::write(lib.root().join("feedback.jsonl"), "{\"x\":1}\n").unwrap();
        drop(conn);
        let backup_path = base.join("backup.zip");
        backup_library(&lib, &backup_path).unwrap();
        assert!(verify_package(&backup_path).ok);

        let broken = base.join("broken.zip");
        {
            let src = std::fs::File::open(&backup_path).unwrap();
            let mut archive = zip::ZipArchive::new(src).unwrap();
            let out = std::fs::File::create(&broken).unwrap();
            let mut writer = zip::ZipWriter::new(out);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).unwrap();
                let name = entry.name().unwrap().into_owned();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                if name.starts_with("files/.trash_meta/") {
                    data = b"not json".to_vec();
                } else if name == "feedback.jsonl" {
                    data = b"not json\n".to_vec();
                }
                writer.start_file(&name, options).unwrap();
                writer.write_all(&data).unwrap();
            }
            writer.finish().unwrap();
        }
        let report = verify_package(&broken);
        assert!(!report.ok);
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("files/.trash_meta/")),
            "problems: {:?}",
            report.problems
        );
        assert!(
            report.problems.iter().any(|p| p.contains("feedback.jsonl")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn claim_failure_classification() {
        assert!(matches!(
            claim_failure(true, "occupied".to_string()),
            ClaimFailure::AlreadyExists
        ));
        match claim_failure(false, "boom".to_string()) {
            ClaimFailure::Other(error) => assert_eq!(error, "boom"),
            ClaimFailure::AlreadyExists => panic!("expected an other failure"),
        }
    }

    #[test]
    fn claim_onto_existing_destination_refuses_overwrite() {
        let base =
            std::env::temp_dir().join(format!("darspack-claimtest-{}", unique_temp_suffix()));
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("source.tmp");
        let dest = base.join("dest.bin");
        std::fs::write(&src, b"new-bytes").unwrap();
        std::fs::write(&dest, b"sentinel").unwrap();
        let result = claim_move_package(&src, &dest);
        assert!(matches!(result, Err(ClaimFailure::AlreadyExists)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"sentinel");
        assert!(src.is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn package_import_detects_subject_from_text_body() {
        let (base, _lib, _conn) = setup("pkgdetect");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = "علوم تجربی فصل ۳ — مقدمه. در این فصل علوم تجربی درباره‌ی گیاهان صحبت می‌کند. علوم تجربی فصل ۳"
            .as_bytes()
            .to_vec();
        let zip_path = base.join("detect.zip");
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
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, true).unwrap();
        assert!(report.failed.is_empty(), "failed: {:?}", report.failed);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].subject.as_deref(), Some("علوم تجربی"));
        assert_eq!(report.imported[0].chapter, Some(3));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn insert_conflict_classification() {
        assert!(insert_conflict_is_pk(
            "خطا در بسته: UNIQUE constraint failed: files.id"
        ));
        assert!(!insert_conflict_is_pk(
            "UNIQUE constraint failed: subjects.name"
        ));
        assert!(!insert_conflict_is_pk("database is locked"));
    }

    #[test]
    fn tracked_cleanup_leaves_foreign_content() {
        let base =
            std::env::temp_dir().join(format!("darspack-cleanuptest-{}", unique_temp_suffix()));
        let dir = base.join("tracked");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let tracked_file = sub.join("mine.txt");
        std::fs::write(&tracked_file, b"mine").unwrap();
        let foreign = dir.join("foreign.txt");
        std::fs::write(&foreign, b"keep").unwrap();
        let created = vec![dir.clone(), sub.clone(), tracked_file.clone()];
        cleanup_tracked(&created);
        assert!(!tracked_file.exists());
        assert!(!sub.exists());
        assert_eq!(std::fs::read(&foreign).unwrap(), b"keep");
        assert!(dir.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_component_below_destination_is_refused() {
        let base = std::env::temp_dir().join(format!("darspack-linktest-{}", unique_temp_suffix()));
        let dest = base.join("dest");
        let outside = base.join("outside");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, dest.join("files")).unwrap();
        assert!(reject_symlink_components(&dest, &dest.join("files").join(".trash")).is_err());
        let plain = base.join("plain");
        std::fs::create_dir_all(plain.join("files")).unwrap();
        assert!(reject_symlink_components(&plain, &plain.join("files")).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn manifest_version_and_problem_cap_helpers() {
        assert!(manifest_version_problem(&serde_json::json!({"version": 1})).is_none());
        assert!(manifest_version_problem(&serde_json::json!({"version": 2})).is_some());
        assert!(manifest_version_problem(&serde_json::json!({})).is_some());
        assert!(manifest_version_problem(&serde_json::json!({"version": "1"})).is_some());

        let mut problems: Vec<String> = (0..600).map(|i| format!("p{i}")).collect();
        cap_problems(&mut problems);
        assert_eq!(problems.len(), MAX_VERIFY_PROBLEMS + 1);
        assert_eq!(problems[0], "p0");
        assert!(problems.last().unwrap().contains("100"));
    }

    #[test]
    fn case_folded_duplicate_members_are_refused() {
        let (base, _lib, _conn) = setup("foldeddup");
        let data = b"some-bytes".to_vec();
        let zip_path = base.join("folded.zip");
        write_package_zip(
            &zip_path,
            &[
                ("files/A.txt".to_string(), data.clone()),
                ("files/a.txt".to_string(), data.clone()),
            ],
            serde_json::json!([package_entry("a.txt", "files/A.txt", &data, None, None)]),
        );
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("تکراری")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn id_chunks_dedupe_and_bound_each_chunk() {
        assert_eq!(
            id_chunks(&[1, 2, 2, 3, 1, 4], 2),
            vec![vec![1, 2], vec![3, 4]]
        );
        assert!(id_chunks(&[], 4).is_empty());
        let many: Vec<i64> = (0..33_005).map(|i| i % 33_000).collect();
        let chunks = id_chunks(&many, 1000);
        assert!(chunks.iter().all(|chunk| chunk.len() <= 1000));
        assert_eq!(
            chunks.iter().map(|chunk| chunk.len()).sum::<usize>(),
            33_000
        );
    }

    #[test]
    fn rows_dedupe_by_stored_name_keeps_first() {
        fn row(id: i64, stored: &str) -> FetchRow {
            FetchRow {
                id,
                entry: ManifestEntry::default(),
                stored_name: stored.to_string(),
            }
        }
        let deduped = dedupe_rows_by_stored_name(vec![
            row(1, "000001.txt"),
            row(2, "000001.txt"),
            row(3, "000002.txt"),
            row(4, ""),
            row(5, ""),
        ]);
        let ids: Vec<i64> = deduped.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 3, 4, 5]);
    }

    #[test]
    fn import_member_cap_matches_restore_ceiling() {
        assert_eq!(import_member_cap(5), 5);
        assert_eq!(
            import_member_cap(MAX_RESTORED_MEMBER_BYTES + 1),
            MAX_RESTORED_MEMBER_BYTES
        );
    }

    #[test]
    fn creation_ceilings_refuse_unrestorable_sizes() {
        let small = vec![("files/a.txt".to_string(), 5u64)];
        assert!(creation_ceiling_error(&small).is_none());
        let at_catalog_cap = vec![("catalog.db".to_string(), MAX_CATALOG_BYTES)];
        assert!(creation_ceiling_error(&at_catalog_cap).is_none());
        let big_member = vec![("files/a.txt".to_string(), MAX_RESTORED_MEMBER_BYTES + 1)];
        assert!(creation_ceiling_error(&big_member).is_some());
        let big_catalog = vec![("catalog.db".to_string(), MAX_CATALOG_BYTES + 1)];
        assert!(creation_ceiling_error(&big_catalog).is_some());
        let big_feedback = vec![("feedback.jsonl".to_string(), MAX_FEEDBACK_BYTES + 1)];
        assert!(creation_ceiling_error(&big_feedback).is_some());
        let many_at_cap = (0..33)
            .map(|i| (format!("files/{i}"), MAX_RESTORED_MEMBER_BYTES))
            .collect::<Vec<_>>();
        let total_error = creation_ceiling_error(&many_at_cap).unwrap();
        assert!(total_error.contains("قابل بازیابی نخواهد بود"));
        let too_many = (0..MAX_PACKAGE_MEMBERS + 1)
            .map(|i| (format!("files/{i}"), 1u64))
            .collect::<Vec<_>>();
        assert!(creation_ceiling_error(&too_many).is_some());
    }

    #[test]
    fn import_package_repairs_missing_file_row() {
        let (base, lib, conn) = setup("importrepair");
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
        let first =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert!(first.failed.is_empty());
        let target: i64 = conn2
            .query_row(
                "SELECT id FROM files GROUP BY sha256 HAVING COUNT(*) = 1 ORDER BY id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let stored: String = conn2
            .query_row(
                "SELECT stored_name FROM files WHERE id = ?1",
                params![target],
                |r| r.get(0),
            )
            .unwrap();
        let path = lib2.root().join("files").join(&stored);
        std::fs::remove_file(&path).unwrap();
        conn2
            .execute(
                "UPDATE files SET available = 0 WHERE id = ?1",
                params![target],
            )
            .unwrap();
        let before: i64 = conn2
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        let second =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert!(second.failed.is_empty(), "failed: {:?}", second.failed);
        assert!(path.is_file());
        let after: i64 = conn2
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, after);
        let available: i64 = conn2
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                params![target],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(available, 1);
        assert!(second.imported.iter().any(|s| s.file_id == target));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_package_skips_same_hash_placeholder_as_duplicate() {
        let (base, _lib, _conn) = setup("pkgplaceholder");
        let data = b"placeholder-body".to_vec();
        let sha = sha256_hex(&data);
        let zip_path = base.join("pkg.zip");
        write_package_zip(
            &zip_path,
            &[("files/000001.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "note.txt",
                "files/000001.txt",
                &data,
                None,
                None
            )]),
        );
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        conn2
            .execute(
                "INSERT INTO files(id, stored_name, original_name, name_norm, \
                 size_bytes, sha256, imported_at, available) \
                 VALUES (1, '', 'inflight.txt', 'inflight.txt', ?1, ?2, \
                 '2026-01-01T00:00:00', 0)",
                params![data.len() as i64, sha],
            )
            .unwrap();
        std::fs::create_dir_all(lib2.root().join("files")).unwrap();
        let report =
            import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).unwrap();
        assert!(report.imported.is_empty());
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].duplicate_of, "inflight.txt");
        let count: i64 = conn2
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_rejects_extreme_compression_ratio() {
        let (base, _lib, _conn) = setup("ratio");
        let zip_path = base.join("bomb.zip");
        let out = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(out);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let data = vec![0u8; RATIO_CHECK_MIN_BYTES as usize + 1024 * 1024];
        writer.start_file("files/000001.txt", options).unwrap();
        writer.write_all(&data).unwrap();
        writer.finish().unwrap();
        let report = verify_package(&zip_path);
        assert!(!report.ok);
        assert!(
            report.problems.iter().any(|p| p.contains("نسبت فشرده‌سازی")),
            "problems: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_declared_member_past_restore_ceiling_fails() {
        let (base, _lib, _conn) = setup("importcap");
        let lib2 = Library::new(base.join("library2"));
        let mut conn2 = lib2.connect().unwrap();
        let data = b"note-body".to_vec();
        let zip_path = base.join("cap.zip");
        write_package_zip(
            &zip_path,
            &[("files/001 - note.txt".to_string(), data.clone())],
            serde_json::json!([package_entry(
                "note.txt",
                "files/001 - note.txt",
                &data,
                None,
                Some(MAX_RESTORED_MEMBER_BYTES as i64 + 1)
            )]),
        );
        assert!(import_package(&mut conn2, &lib2.root().join("files"), &zip_path, false).is_err());
        assert_eq!(lib2.summary(&conn2).unwrap().total, 0);
        let _ = std::fs::remove_dir_all(&base);
    }
}
