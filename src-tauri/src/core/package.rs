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
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::db;
use super::library::{ImportReport, ImportSuggestion, Library, SkippedDuplicate};
use super::normalize::match_key;

pub const FORMAT: &str = "darspack-package";
pub const VERSION: i64 = 1;

const KNOWN_EXTRA_MEMBERS: [&str; 2] = ["catalog.db", "RESTORE-راهنما.txt"];
const MAX_MANIFEST_BYTES: u64 = 10 * 1024 * 1024;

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
            Some(c) if c != 0 => format!("فصل {c}"),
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
            Ok((
                r.get::<_, i64>(0)?,
                FetchRow {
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
/// `skip_missing` (backup), catalogued files gone from disk are left
/// out of the manifest and reported, instead of aborting the export.
pub fn export_package(
    conn: &Connection,
    files_dir: &Path,
    file_ids: &[i64],
    out_path: &Path,
    stored_names: bool,
    skip_missing: bool,
) -> Result<ExportInfo, String> {
    export_with_extras(conn, files_dir, file_ids, out_path, stored_names, skip_missing, &[])
}

fn export_with_extras(
    conn: &Connection,
    files_dir: &Path,
    file_ids: &[i64],
    out_path: &Path,
    stored_names: bool,
    skip_missing: bool,
    extras: &[(String, ExtraSource)],
) -> Result<ExportInfo, String> {
    let entries = fetch_entries(conn, file_ids)?;
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(err_text)?;
    }
    let stem = out_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "package".to_string());
    let tmp_path = out_path.with_file_name(format!(".{stem}.tmp-{}.zip", std::process::id()));

    let write_result = (|| -> Result<(Vec<u8>, Vec<String>, usize), String> {
        let file = std::fs::File::create(&tmp_path).map_err(err_text)?;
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
            let src = files_dir.join(&row.stored_name);
            if row.stored_name.is_empty() || !src.is_file() {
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
            std::io::copy(&mut src_file, &mut writer).map_err(err_text)?;
            let mut entry = row.entry;
            entry.path = arc;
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
    std::fs::rename(&tmp_path, out_path).map_err(err_text)?;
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
        if !name_set.contains(arc) {
            problems.push(format!("گم‌شده: {name} ({arc})"));
            continue;
        }
        listed.insert(arc.to_string());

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
            loop {
                let read = member.read(&mut buffer).map_err(|e| e.to_string())?;
                if read == 0 {
                    break;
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
                && !KNOWN_EXTRA_MEMBERS.contains(&n.as_str())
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
                if f.fract() == 0.0 && f >= 0.0 && f <= 40.0 {
                    Some(f as i64)
                } else {
                    None
                }
            })
        })?;
        if (0..=40).contains(&n) {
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

    let tx = conn.transaction().map_err(err_text)?;
    let mut report = ImportReport::default();
    let mut tmp_counter = 0u32;

    for entry in entries {
        let original_name = entry.name.clone();
        if entry.path.is_empty() {
            report.failed.push(original_name);
            continue;
        }
        tmp_counter += 1;
        let tmp_path =
            files_dir.join(format!(".imp_pkg_tmp_{}_{}", std::process::id(), tmp_counter));
        let extract_result = (|| -> Result<(String, i64), String> {
            let mut member = archive
                .by_name(&entry.path)
                .map_err(|e| e.to_string())?;
            let mut out_file = std::fs::File::create(&tmp_path).map_err(err_text)?;
            let mut hasher = Sha256::new();
            let mut written: i64 = 0;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = member.read(&mut buffer).map_err(|e| e.to_string())?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                out_file
                    .write_all(&buffer[..read])
                    .map_err(err_text)?;
                written += read as i64;
            }
            let digest = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            Ok((digest, written))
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

        let existing: Option<String> = tx
            .query_row(
                "SELECT original_name FROM files WHERE sha256 = ?1 LIMIT 1",
                params![sha],
                |r| r.get(0),
            )
            .optional()
            .map_err(err_text)?;
        if let Some(duplicate_of) = existing {
            let _ = std::fs::remove_file(&tmp_path);
            tx.execute(
                "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![now_iso(), sha, written, original_name],
            )
            .map_err(err_text)?;
            report.skipped.push(SkippedDuplicate {
                name: original_name,
                duplicate_of,
            });
            continue;
        }

        let id: i64 = tx
            .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM files", [], |r| r.get(0))
            .map_err(err_text)?;
        let ext = original_name
            .rsplit('.')
            .next()
            .filter(|e| !e.is_empty() && original_name.contains('.'))
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let stored_name = format!("{id:06}{ext}");
        if std::fs::rename(&tmp_path, files_dir.join(&stored_name)).is_err() {
            report.failed.push(original_name);
            continue;
        }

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

    db::log(&tx, "import_package", &format!("{} files", report.imported.len()))
        .map_err(err_text)?;
    tx.commit().map_err(err_text)?;
    Ok(report)
}

const RESTORE_GUIDE: &str = r#"بازگردانی پشتیبان درس‌پک — راهنما
=================================

این فایل یک پشتیبانِ کامل کتابخانه است:
  - manifest.json + پوشه‌ی files/ + index.html : فایل‌ها و فهرست قابل مرور آن‌ها
  - catalog.db : پایگاه داده (فراداده، درس‌ها، برچسب‌ها، تاریخچه)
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

/// Write the one-click backup ZIP: a consistent catalog snapshot
/// (`VACUUM INTO`, the WAL-safe copy) taken first, then the package
/// export read *from the snapshot* with stored names preserved, plus
/// the snapshot and the restore guide as extra members.
pub fn backup_library(lib: &Library, out_path: &Path) -> Result<ExportInfo, String> {
    let files_dir = lib.root().join("files");
    let snapshot = std::env::temp_dir().join(format!(
        "darspack-snapshot-{}.db",
        std::process::id()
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
        let extras = vec![
            ("catalog.db".to_string(), ExtraSource::File(snapshot.clone())),
            (
                "RESTORE-راهنما.txt".to_string(),
                ExtraSource::Bytes(RESTORE_GUIDE.as_bytes().to_vec()),
            ),
        ];
        export_with_extras(
            &snap_conn,
            &files_dir,
            &ids,
            out_path,
            true,
            true,
            &extras,
        )
    })();

    let _ = std::fs::remove_file(&snapshot);
    let _ = std::fs::remove_file(format!("{}-wal", snapshot.to_string_lossy()));
    let _ = std::fs::remove_file(format!("{}-shm", snapshot.to_string_lossy()));
    snapshot_result
}

/// Restore a backup ZIP into an empty destination folder: verifies the
/// package first, then extracts `catalog.db` + `files/…` (zip-slip
/// guarded). The caller points the app's library setting at the result.
/// Returns how many library files were extracted.
pub fn restore_backup(zip_path: &Path, dest_dir: &Path) -> Result<usize, String> {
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
    let cleanup_on_error = |created_root: bool| {
        if !dest_existed && created_root {
            let _ = std::fs::remove_dir_all(dest_dir);
        }
    };
    std::fs::create_dir_all(dest_dir.join("files")).map_err(err_text)?;

    let file = std::fs::File::open(zip_path).map_err(err_text)?;
    let mut archive = zip::ZipArchive::new(file).map_err(err_text)?;
    let mut count = 0usize;
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let name = entry.name().to_string();
        if name.split('/').any(|part| part == "..") || name.starts_with('/') {
            cleanup_on_error(true);
            return Err(format!("مسیر ناامن در بسته: {name}"));
        }
        if name == "catalog.db" {
            let mut out = std::fs::File::create(dest_dir.join("catalog.db"))
                .map_err(err_text)?;
            if std::io::copy(&mut entry, &mut out).is_err() {
                cleanup_on_error(true);
                return Err("استخراج پشتیبان ناموفق بود".to_string());
            }
        } else if let Some(rest) = name.strip_prefix("files/") {
            if rest.is_empty() || name.ends_with('/') {
                continue;
            }
            let target = dest_dir.join("files").join(rest);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(err_text)?;
            }
            let mut out = std::fs::File::create(&target).map_err(err_text)?;
            if std::io::copy(&mut entry, &mut out).is_err() {
                cleanup_on_error(true);
                return Err("استخراج پشتیبان ناموفق بود".to_string());
            }
            count += 1;
        }
        // manifest.json / index.html / guide are informational on restore.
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
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        (base, lib, conn)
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
}
