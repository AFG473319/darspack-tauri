//! LAN sync manifest + metadata merge (همگام‌سازی).
//!
//! The manifest is the unit of exchange between this desktop and the
//! mobile app: every catalog row keyed by content hash, plus trashed
//! hashes. The merge rule is fill-blanks-only in both directions: a
//! blank field takes the other side's value, two different non-blank
//! values are a conflict (each side keeps its own), and deletions
//! never propagate. Pure catalog logic — the HTTP transport lives in
//! `crate::lan`.

use rusqlite::{params, Connection, TransactionBehavior};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::db;
use super::library::{hash_file, is_plain_stored_name, CommitGate, Library};
use super::normalize::match_key;

/// One device's metadata record for a content hash (sync-meta body).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SyncMeta {
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub chapter: Option<i64>,
    #[serde(default)]
    pub lesson: Option<i64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub school_year: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn err_text(e: impl std::fmt::Display) -> String {
    format!("خطا در همگام‌سازی: {e}")
}

/// Bounds for one incoming metadata record, matching the Python sync
/// contract: subject 120 characters, school year 64, note 2000,
/// at most 50 tags of 64 characters each. Chapter and lesson are
/// bounded to 1..=999 by `clean_chapter_lesson`.
const MAX_SYNC_SUBJECT_CHARS: usize = 120;
const MAX_SYNC_YEAR_CHARS: usize = 64;
const MAX_SYNC_NOTE_CHARS: usize = 2000;
const MAX_SYNC_TAGS: usize = 50;
const MAX_SYNC_TAG_CHARS: usize = 64;
const MAX_SYNC_CHAPTER_OR_LESSON: i64 = 999;
/// Cap on distinct hashes in the simple catalog manifest.
const MAX_MANIFEST_ENTRIES: usize = 10_000;

/// True when `path` itself is a symbolic link. Manifest building
/// never follows one for a stored or trashed file.
fn path_is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn mtime_key(metadata: &std::fs::Metadata) -> (u64, u32) {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0))
}

/// `{sha256: {name, size}}` — the simple catalog manifest (browser API).
/// Duplicate hashes collapse deterministically (an available row wins,
/// then the lowest id), and distinct hashes are capped in SQL before
/// any row is materialised; when the cap bites, two additive keys
/// (`truncated`, `total_files`) carry the truth (Python `web/sync.py`).
pub fn catalog_manifest(conn: &Connection) -> Result<serde_json::Value, String> {
    let total: i64 = conn
        .query_row("SELECT COUNT(DISTINCT sha256) FROM files", [], |r| r.get(0))
        .map_err(err_text)?;
    let mut stmt = conn
        .prepare(
            "SELECT sha256, original_name, size_bytes, available, id FROM files \
             WHERE sha256 IN (SELECT sha256 FROM files \
                              GROUP BY sha256 ORDER BY sha256 LIMIT ?1) \
             ORDER BY sha256, id",
        )
        .map_err(err_text)?;
    let rows = stmt
        .query_map([MAX_MANIFEST_ENTRIES as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .map_err(err_text)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err_text)?;
    let mut map: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    for (sha, name, size, available, _id) in rows {
        let is_available = available != 0;
        let replace = match map.get(&sha) {
            None => true,
            Some(existing) => {
                is_available && !existing["_available"].as_bool().unwrap_or(false)
            }
        };
        if replace {
            map.insert(
                sha,
                serde_json::json!({
                    "name": name,
                    "size": size,
                    "_available": is_available,
                }),
            );
        }
    }
    for value in map.values_mut() {
        if let Some(obj) = value.as_object_mut() {
            obj.remove("_available");
        }
    }
    if total > MAX_MANIFEST_ENTRIES as i64 {
        map.insert("truncated".to_string(), serde_json::json!(true));
        map.insert("total_files".to_string(), serde_json::json!(total));
    }
    Ok(serde_json::Value::Object(map))
}

/// Trash hashes keyed by (path, modification time, size): a manifest
/// call reuses the hash from an earlier call while the file behind
/// the entry is unchanged, instead of re-reading the whole file.
type TrashHashKey = (PathBuf, u64, u32, u64);
type TrashHashCache = Mutex<HashMap<TrashHashKey, String>>;
static TRASH_HASH_CACHE: std::sync::LazyLock<TrashHashCache> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn cached_trash_hash(path: &Path, size: u64, mtime_secs: u64, mtime_ns: u32) -> Option<String> {
    if path_is_symlink(path) {
        return None;
    }
    // Revalidate the caller's key against the file as it is now: a
    // stale key (the file changed size or modification time since
    // the caller statted it, or the entry was replaced) bypasses
    // the cache and is hashed fresh under its current key, so a
    // manifest never reports a hash remembered for different
    // content behind the same path.
    let current = std::fs::metadata(path).ok()?;
    if !current.is_file() {
        return None;
    }
    let (current_secs, current_ns) = mtime_key(&current);
    let key = (path.to_path_buf(), current_secs, current_ns, current.len());
    let caller_matches =
        current.len() == size && (current_secs, current_ns) == (mtime_secs, mtime_ns);
    // A stale caller key means the entry changed since it was
    // statted. Hash fresh and let the insert below replace any
    // cache entry under the current key, because a same-size
    // rewrite can keep the modification time on coarse clocks.
    let cached = if caller_matches {
        TRASH_HASH_CACHE.lock().unwrap().get(&key).cloned()
    } else {
        None
    };
    if let Some(sha) = cached {
        return Some(sha);
    }
    let sha = hash_file(path).ok()?;
    let mut cache = TRASH_HASH_CACHE.lock().unwrap();
    if cache.len() >= 1024 {
        cache.clear();
    }
    cache.insert(key, sha.clone());
    Some(sha)
}

/// The full sync manifest for the mobile app: `{files: [...], trashed: [...]}`.
/// Every catalog row is listed (the client dedups by hash, first wins),
/// trashed entries carry the hash of the file waiting in the trash.
pub fn sync_manifest(conn: &Connection, lib: &Library) -> Result<serde_json::Value, String> {
    let mut stmt = conn
        .prepare(
            "SELECT f.id, f.sha256, f.original_name, f.size_bytes, f.available, \
             s.name, f.chapter, f.lesson, f.kind, f.school_year, f.note, f.imported_at, \
             f.stored_name \
             FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
             ORDER BY f.id",
        )
        .map_err(err_text)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
            ))
        })
        .map_err(err_text)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err_text)?;
    drop(stmt);

    let mut tag_map: HashMap<i64, Vec<String>> = HashMap::new();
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

    let files_dir = lib.root().join("files");
    let files: Vec<serde_json::Value> = rows
        .into_iter()
        .map(
            |(
                id,
                sha,
                name,
                size,
                available,
                subject,
                chapter,
                lesson,
                kind,
                school_year,
                note,
                imported_at,
                stored_name,
            )| {
                // A row counts as available only while its file is
                // actually on disk under a plain stored name, with
                // neither the files entry nor the file itself a
                // symbolic link.
                let present = is_plain_stored_name(&stored_name)
                    && !path_is_symlink(&files_dir)
                    && !path_is_symlink(&files_dir.join(&stored_name))
                    && files_dir.join(&stored_name).is_file();
                serde_json::json!({
                    "id": id,
                    "sha256": sha,
                    "name": name,
                    "size": size,
                    "available": available != 0 && present,
                    "subject": subject,
                    "chapter": chapter,
                    "lesson": lesson,
                    "kind": kind,
                    "school_year": school_year,
                    "note": note.unwrap_or_default(),
                    "tags": tag_map.get(&id).cloned().unwrap_or_default(),
                    "imported_at": imported_at,
                })
            },
        )
        .collect();

    let trash_dir = lib.root().join("files").join(".trash");
    let trash_reachable = !path_is_symlink(&files_dir) && !path_is_symlink(&trash_dir);
    let mut trashed = Vec::new();
    for entry in lib.list_trash() {
        if !trash_reachable || !is_plain_stored_name(&entry.trash_name) {
            continue;
        }
        let trash_path = trash_dir.join(&entry.trash_name);
        if path_is_symlink(&trash_path) {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&trash_path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let (mtime_secs, mtime_ns) = mtime_key(&metadata);
        let Some(sha) = cached_trash_hash(&trash_path, metadata.len(), mtime_secs, mtime_ns) else {
            continue;
        };
        trashed.push(serde_json::json!({
            "sha256": sha,
            "name": entry.original_name,
            "size": entry.size_bytes,
            "deleted_at": entry.deleted_at.clone().unwrap_or_default(),
        }));
    }

    Ok(serde_json::json!({ "files": files, "trashed": trashed }))
}

const FIELD_ORDER: [&str; 7] = [
    "subject",
    "chapter",
    "lesson",
    "kind",
    "school_year",
    "note",
    "tags",
];

fn clean_chapter_lesson(value: Option<i64>) -> Option<i64> {
    value.filter(|n| (1..=MAX_SYNC_CHAPTER_OR_LESSON).contains(n))
}

/// A trimmed incoming string feature, kept only when it fits its
/// bound; an over-long value is dropped whole rather than stored
/// truncated, so a coded field (subject name, school year) never
/// lands half-written.
fn bounded_trimmed(value: Option<&str>, max_chars: usize) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars {
        return None;
    }
    Some(trimmed.to_string())
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for tag in tags {
        if out.len() >= MAX_SYNC_TAGS {
            break;
        }
        let trimmed = tag.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_SYNC_TAG_CHARS {
            continue;
        }
        if seen.insert(match_key(trimmed)) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// A stored chapter/lesson counts as set only inside 1..=999;
/// anything else (unset, or a legacy out-of-range value) is blank
/// for fill purposes.
fn valid_chapter_lesson(value: Option<i64>) -> Option<i64> {
    value.filter(|n| (1..=MAX_SYNC_CHAPTER_OR_LESSON).contains(n))
}

fn stored_text_is_blank(value: &Option<String>) -> bool {
    value.as_ref().map(|s| s.trim().is_empty()).unwrap_or(true)
}

/// Apply one device's metadata record to every local row with this hash,
/// fill-blanks-only. Returns (changed rows, applied fields, conflict
/// fields) — field names in the canonical order above.
pub fn apply_meta_fill_blanks(
    conn: &mut Connection,
    sha: &str,
    meta: &SyncMeta,
) -> Result<(usize, Vec<String>, Vec<String>), String> {
    apply_meta_fill_blanks_if_live(conn, sha, meta, None)
}

/// As [`apply_meta_fill_blanks`], but when a commit gate is given
/// a permit from it is held across the transaction commit: when
/// the gate refuses (the session that carried this record has
/// ended), nothing is written and the merge reports zero changed
/// rows. The snapshot and the writes happen inside one IMMEDIATE
/// transaction, so the values the fill decision is based on
/// cannot change under it, and a non-blank stored value is never
/// overwritten by a different incoming one.
pub fn apply_meta_fill_blanks_if_live(
    conn: &mut Connection,
    sha: &str,
    meta: &SyncMeta,
    gate: Option<&dyn CommitGate>,
) -> Result<(usize, Vec<String>, Vec<String>), String> {
    if let Some(gate) = gate {
        if gate.hold().is_none() {
            return Ok((0, Vec::new(), Vec::new()));
        }
    }
    let clean_subject = bounded_trimmed(meta.subject.as_deref(), MAX_SYNC_SUBJECT_CHARS);
    let clean_chapter = clean_chapter_lesson(meta.chapter);
    let clean_lesson = clean_chapter_lesson(meta.lesson);
    let clean_kind = meta
        .kind
        .as_deref()
        .and_then(db::resolve_kind)
        .map(str::to_string);
    let clean_year = bounded_trimmed(meta.school_year.as_deref(), MAX_SYNC_YEAR_CHARS);
    // A note is free text: an over-long one is cut to the bound
    // instead of dropped whole.
    let clean_note = meta.note.clone().filter(|n| !n.trim().is_empty()).map(|n| {
        if n.chars().count() > MAX_SYNC_NOTE_CHARS {
            n.chars().take(MAX_SYNC_NOTE_CHARS).collect()
        } else {
            n
        }
    });
    let clean_tags = clean_tags(&meta.tags);

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err_text)?;
    // Snapshot current rows + tags inside the transaction, before
    // mutating anything.
    let mut stmt = tx
        .prepare(
            "SELECT f.id, f.subject_id, s.name, f.chapter, f.lesson, f.kind, \
             f.school_year, f.note \
             FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
             WHERE f.sha256 = ?1 ORDER BY f.id",
        )
        .map_err(err_text)?;
    let rows = stmt
        .query_map(params![sha], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
            ))
        })
        .map_err(err_text)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err_text)?;
    drop(stmt);

    let mut tag_map: HashMap<i64, Vec<String>> = HashMap::new();
    for (id, ..) in &rows {
        let mut stmt = tx
            .prepare(
                "SELECT t.name FROM tags t JOIN file_tags ft ON ft.tag_id = t.id \
                 WHERE ft.file_id = ?1 ORDER BY t.name",
            )
            .map_err(err_text)?;
        let tags = stmt
            .query_map(params![id], |r| r.get::<_, String>(0))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        tag_map.insert(*id, tags);
    }

    let mut applied: HashSet<String> = HashSet::new();
    let mut conflicts: HashSet<String> = HashSet::new();
    let mut changed_rows = 0usize;

    for (id, subject_id, subject_name, chapter, lesson, kind, school_year, note) in &rows {
        let current_note = note.clone().unwrap_or_default();
        let current_tags = tag_map.get(id).cloned().unwrap_or_default();
        let mut new_subject_id = *subject_id;
        let mut new_chapter = *chapter;
        let mut new_lesson = *lesson;
        let mut new_kind = kind.clone();
        let mut new_year = school_year.clone();
        let mut new_note = current_note.clone();
        let mut changed = false;

        if let Some(subject) = &clean_subject {
            match subject_name {
                None => {
                    new_subject_id =
                        db::get_or_create(&tx, "subjects", subject).map_err(err_text)?;
                    applied.insert("subject".to_string());
                    changed = true;
                }
                Some(current) if current.trim().is_empty() => {
                    new_subject_id =
                        db::get_or_create(&tx, "subjects", subject).map_err(err_text)?;
                    applied.insert("subject".to_string());
                    changed = true;
                }
                Some(current) => {
                    if match_key(current) != match_key(subject) {
                        conflicts.insert("subject".to_string());
                    }
                }
            }
        }
        if let Some(n) = clean_chapter {
            match valid_chapter_lesson(*chapter) {
                None => {
                    new_chapter = Some(n);
                    applied.insert("chapter".to_string());
                    changed = true;
                }
                Some(cur) if cur != n => {
                    conflicts.insert("chapter".to_string());
                }
                _ => {}
            }
        }
        if let Some(n) = clean_lesson {
            match valid_chapter_lesson(*lesson) {
                None => {
                    new_lesson = Some(n);
                    applied.insert("lesson".to_string());
                    changed = true;
                }
                Some(cur) if cur != n => {
                    conflicts.insert("lesson".to_string());
                }
                _ => {}
            }
        }
        if let Some(k) = &clean_kind {
            if stored_text_is_blank(kind) {
                new_kind = Some(k.clone());
                applied.insert("kind".to_string());
                changed = true;
            } else if kind.as_ref() != Some(k) {
                conflicts.insert("kind".to_string());
            }
        }
        if let Some(y) = &clean_year {
            if stored_text_is_blank(school_year) {
                new_year = Some(y.clone());
                applied.insert("school_year".to_string());
                changed = true;
            } else if school_year.as_ref() != Some(y) {
                conflicts.insert("school_year".to_string());
            }
        }
        if let Some(n) = &clean_note {
            if current_note.trim().is_empty() {
                new_note = n.clone();
                applied.insert("note".to_string());
                changed = true;
            } else if current_note != *n {
                conflicts.insert("note".to_string());
            }
        }
        if !clean_tags.is_empty() {
            if current_tags.is_empty() {
                tx.execute("DELETE FROM file_tags WHERE file_id = ?1", params![id])
                    .map_err(err_text)?;
                for tag in &clean_tags {
                    if let Some(tag_id) = db::get_or_create(&tx, "tags", tag).map_err(err_text)? {
                        tx.execute(
                            "INSERT OR IGNORE INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
                            params![id, tag_id],
                        )
                        .map_err(err_text)?;
                    }
                }
                applied.insert("tags".to_string());
                changed = true;
            } else {
                let current_keys: HashSet<String> =
                    current_tags.iter().map(|t| match_key(t)).collect();
                let incoming_keys: HashSet<String> =
                    clean_tags.iter().map(|t| match_key(t)).collect();
                if current_keys != incoming_keys {
                    conflicts.insert("tags".to_string());
                }
            }
        }

        if changed {
            tx.execute(
                "UPDATE files SET subject_id = ?1, chapter = ?2, lesson = ?3, \
                 kind = ?4, school_year = ?5, note = ?6 WHERE id = ?7",
                params![
                    new_subject_id,
                    new_chapter,
                    new_lesson,
                    new_kind,
                    new_year,
                    new_note,
                    id
                ],
            )
            .map_err(err_text)?;
            changed_rows += 1;
        }
    }

    if changed_rows > 0 {
        // Char-bounded, not byte-bounded: a catalog copied around by
        // hand can carry any text in a hash column, and slicing at a
        // fixed byte offset could split a multi-byte character.
        let short: String = sha.chars().take(12).collect();
        db::log(&tx, "sync_meta", &format!("{short}…")).map_err(err_text)?;
    }
    // Hold the gate permit across the commit itself: when the
    // carrying session is gone, the transaction rolls back as it
    // drops and nothing is reported as changed.
    let _permit: Option<Box<dyn Send + '_>> = match gate {
        None => None,
        Some(gate) => match gate.hold() {
            Some(permit) => Some(permit),
            None => return Ok((0, Vec::new(), Vec::new())),
        },
    };
    tx.commit().map_err(err_text)?;

    let ordered = |set: &HashSet<String>| -> Vec<String> {
        FIELD_ORDER
            .iter()
            .filter(|f| set.contains(**f))
            .map(|f| f.to_string())
            .collect()
    };
    Ok((changed_rows, ordered(&applied), ordered(&conflicts)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;
    use std::path::PathBuf;

    fn setup(label: &str) -> (PathBuf, Library, rusqlite::Connection) {
        let base =
            std::env::temp_dir().join(format!("darspack-synctest-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        (base, lib, conn)
    }

    #[test]
    fn sync_manifest_lists_files_and_trash() {
        let (base, lib, conn) = setup("manifest");
        let manifest = sync_manifest(&conn, &lib).unwrap();
        let files = manifest["files"].as_array().unwrap();
        assert_eq!(files.len(), 9);
        assert!(files
            .iter()
            .all(|f| f["sha256"].as_str().unwrap().len() == 64));
        assert!(manifest["trashed"].as_array().unwrap().is_empty());

        let basic = catalog_manifest(&conn).unwrap();
        // 9 rows, one exact-duplicate pair → 8 distinct hashes
        assert_eq!(basic.as_object().unwrap().len(), 8);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn meta_fill_blanks_only_never_overwrites() {
        let (base, _lib, mut conn) = setup("merge");
        // The unclassified sample file:
        let (sha, id): (String, i64) = conn
            .query_row(
                "SELECT sha256, id FROM files WHERE subject_id IS NULL",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();

        let meta = SyncMeta {
            subject: Some("مطالعات اجتماعی".to_string()),
            chapter: Some(2),
            kind: Some("سایر".to_string()),
            school_year: Some("1405-1406".to_string()),
            note: Some("از گوشی".to_string()),
            tags: vec!["مهم".to_string()],
            ..Default::default()
        };
        let (rows, applied, conflicts) = apply_meta_fill_blanks(&mut conn, &sha, &meta).unwrap();
        assert_eq!(rows, 1);
        assert!(applied.contains(&"subject".to_string()));
        assert!(applied.contains(&"tags".to_string()));
        assert!(conflicts.is_empty());

        // A second, different record must conflict, never overwrite.
        let meta2 = SyncMeta {
            subject: Some("هنر".to_string()),
            chapter: Some(7),
            kind: Some("کاربرگ".to_string()),
            ..Default::default()
        };
        let (rows2, applied2, conflicts2) =
            apply_meta_fill_blanks(&mut conn, &sha, &meta2).unwrap();
        assert_eq!(rows2, 0);
        assert!(applied2.is_empty());
        assert!(conflicts2.contains(&"subject".to_string()));
        assert!(conflicts2.contains(&"chapter".to_string()));

        let subject: String = conn
            .query_row(
                "SELECT s.name FROM files f JOIN subjects s ON s.id = f.subject_id \
                 WHERE f.id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(subject, "مطالعات اجتماعی");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn catalog_manifest_prefers_available_row_and_sync_accepts_chapter_999() {
        let (base, _lib, mut conn) = setup("manifestrep");
        let (sha, id): (String, i64) = conn
            .query_row(
                "SELECT sha256, id FROM files ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        conn.execute(
            "UPDATE files SET available = 0, chapter = NULL, lesson = NULL, \
             original_name = 'missing.txt' WHERE id = ?1",
            params![id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, sha256, \
             imported_at, available) VALUES (?1, '999999.txt', 'available.txt', \
             'available.txt', 1, ?2, '2026-01-01T00:00:00', 1)",
            params![999_999, sha],
        )
        .unwrap();
        let basic = catalog_manifest(&conn).unwrap();
        assert_eq!(basic[&sha]["name"], "available.txt");
        assert!(basic.get("truncated").is_none());

        // A chapter/lesson of 999 is valid in the Python sync contract.
        let meta = SyncMeta {
            chapter: Some(999),
            lesson: Some(999),
            ..Default::default()
        };
        let (_rows, applied, conflicts) = apply_meta_fill_blanks(&mut conn, &sha, &meta).unwrap();
        assert!(applied.contains(&"chapter".to_string()));
        assert!(applied.contains(&"lesson".to_string()));
        assert!(conflicts.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn manifest_does_not_claim_a_missing_file_available() {
        let (base, lib, conn) = setup("missingfile");
        let (id, stored_name): (i64, String) = conn
            .query_row(
                "SELECT id, stored_name FROM files ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let path = lib.root().join("files").join(&stored_name);
        assert!(path.is_file());
        std::fs::remove_file(&path).unwrap();

        let manifest = sync_manifest(&conn, &lib).unwrap();
        let entry = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .expect("row still listed");
        assert_eq!(entry["available"], false);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn trash_hash_cache_revalidates_its_key() {
        let (base, _lib, _conn) = setup("trashhash");
        let path = base.join("trash-entry.bin");
        std::fs::write(&path, b"aaaa").unwrap();

        let meta = std::fs::metadata(&path).unwrap();
        let (secs, ns) = mtime_key(&meta);
        let first = cached_trash_hash(&path, meta.len(), secs, ns).unwrap();
        assert_eq!(first, hash_file(&path).unwrap());
        // A matching key reuses the cached hash.
        assert_eq!(
            cached_trash_hash(&path, meta.len(), secs, ns).unwrap(),
            first
        );

        std::fs::write(&path, b"bbbb").unwrap();
        assert_ne!(hash_file(&path).unwrap(), first);
        // A stale key (here: a size the file no longer has) is
        // revalidated against the file and hashed fresh instead of
        // reporting the remembered hash.
        let fresh = cached_trash_hash(&path, 999, 1, 0).unwrap();
        assert_eq!(fresh, hash_file(&path).unwrap());
        assert_ne!(fresh, first);
        // And the current key now serves the new content's hash.
        let meta2 = std::fs::metadata(&path).unwrap();
        let (secs2, ns2) = mtime_key(&meta2);
        assert_eq!(
            cached_trash_hash(&path, meta2.len(), secs2, ns2).unwrap(),
            fresh
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    struct FirstHoldOnlyGateSync {
        calls: std::sync::atomic::AtomicU64,
    }

    impl CommitGate for FirstHoldOnlyGateSync {
        fn hold(&self) -> Option<Box<dyn Send + '_>> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                Some(Box::new(()))
            } else {
                None
            }
        }
    }

    #[test]
    fn meta_apply_writes_nothing_when_the_gate_closes_mid_merge() {
        let (base, _lib, mut conn) = setup("metagate");
        let sha: String = conn
            .query_row(
                "SELECT sha256 FROM files WHERE subject_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let meta = SyncMeta {
            subject: Some("هنر".to_string()),
            chapter: Some(2),
            ..Default::default()
        };
        // The gate is open for the first check and closed by the
        // pre-commit check: the merge must roll back whole.
        let gate = FirstHoldOnlyGateSync {
            calls: std::sync::atomic::AtomicU64::new(0),
        };
        let (rows, applied, conflicts) =
            apply_meta_fill_blanks_if_live(&mut conn, &sha, &meta, Some(&gate)).unwrap();
        assert_eq!(rows, 0);
        assert!(applied.is_empty());
        assert!(conflicts.is_empty());
        let subject_id: Option<i64> = conn
            .query_row(
                "SELECT subject_id FROM files WHERE sha256 = ?1",
                params![sha],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(subject_id, None, "nothing was written");
        // A later merge under a live gate still fills the blank.
        let (rows, applied, _) = apply_meta_fill_blanks(&mut conn, &sha, &meta).unwrap();
        assert_eq!(rows, 1);
        assert!(applied.contains(&"subject".to_string()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn meta_bounds_drop_or_cut_overlong_fields_and_still_fill_blanks() {
        let (base, _lib, mut conn) = setup("metabounds");
        let (sha, id): (String, i64) = conn
            .query_row(
                "SELECT sha256, id FROM files WHERE subject_id IS NULL",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        // A whitespace-only stored note counts as blank.
        conn.execute("UPDATE files SET note = '   ' WHERE id = ?1", params![id])
            .unwrap();

        let mut tags: Vec<String> = (0..55).map(|i| format!("tag{i}")).collect();
        tags.push("x".repeat(65));
        let meta = SyncMeta {
            subject: Some("x".repeat(121)),
            school_year: Some("y".repeat(65)),
            note: Some("n".repeat(2100)),
            chapter: Some(1000),
            tags,
            ..Default::default()
        };
        let (rows, applied, _conflicts) = apply_meta_fill_blanks(&mut conn, &sha, &meta).unwrap();
        assert_eq!(rows, 1);
        assert!(!applied.contains(&"subject".to_string()));
        assert!(!applied.contains(&"school_year".to_string()));
        assert!(!applied.contains(&"chapter".to_string()));
        assert!(applied.contains(&"note".to_string()));
        assert!(applied.contains(&"tags".to_string()));

        let subject_id: Option<i64> = conn
            .query_row(
                "SELECT subject_id FROM files WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(subject_id, None, "over-long subject stored nothing");
        let note_len: usize = conn
            .query_row(
                "SELECT LENGTH(note) FROM files WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(note_len, MAX_SYNC_NOTE_CHARS);
        let tag_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM file_tags WHERE file_id = ?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tag_count, MAX_SYNC_TAGS as i64);

        // In-bounds values still fill the blanks...
        let meta2 = SyncMeta {
            subject: Some("ریاضی".to_string()),
            chapter: Some(3),
            ..Default::default()
        };
        let (rows2, applied2, _) = apply_meta_fill_blanks(&mut conn, &sha, &meta2).unwrap();
        assert_eq!(rows2, 1);
        assert!(applied2.contains(&"subject".to_string()));
        assert!(applied2.contains(&"chapter".to_string()));

        // ...and a different non-blank value never overwrites.
        let meta3 = SyncMeta {
            subject: Some("هنر".to_string()),
            chapter: Some(9),
            ..Default::default()
        };
        let (rows3, applied3, conflicts3) =
            apply_meta_fill_blanks(&mut conn, &sha, &meta3).unwrap();
        assert_eq!(rows3, 0);
        assert!(applied3.is_empty());
        assert!(conflicts3.contains(&"subject".to_string()));
        assert!(conflicts3.contains(&"chapter".to_string()));
        let _ = std::fs::remove_dir_all(&base);
    }
}
