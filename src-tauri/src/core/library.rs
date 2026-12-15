//! Library (کتابخانه): paths, open/create, file queries, sample seeding.
//!
//! The library layout is the Python app's, byte for byte: a root folder
//! holding `catalog.db` and `files/000NNN.<ext>` (flat — the catalog is
//! the organization, not folder trees), with `files/.trash/` +
//! `files/.trash_meta/` for deleted files. Default root:
//! `~/Documents/DarsPackTauriLibrary`, with the same Linux XDG rules as the
//! Python app (`paths.py`).
//!
//! Commands are stateless per call (see `docs/architecture.md`): every
//! operation opens the catalog, ensures the schema, runs, and closes.

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::db;
use super::dedup::{compute_issues, FileIssue};
use super::normalize::match_key;

fn err_text(e: impl std::fmt::Display) -> String {
    format!("خطا در کتابخانه: {e}")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectCount {
    pub id: i64,
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySummary {
    pub library_path: String,
    pub total: i64,
    pub unclassified: i64,
    pub subjects: Vec<SubjectCount>,
    pub dup_wasted_bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRow {
    pub id: i64,
    pub original_name: String,
    pub stored_name: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub imported_at: String,
    pub subject_id: Option<i64>,
    pub subject_name: Option<String>,
    pub chapter: Option<i64>,
    pub lesson: Option<i64>,
    pub school_year: Option<String>,
    pub kind: Option<String>,
    pub note: String,
    pub tags: Vec<String>,
    pub available: bool,
    pub issue: FileIssue,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashEntry {
    pub trash_name: String,
    pub stored_name: String,
    pub original_name: String,
    pub subject_name: Option<String>,
    pub kind: Option<String>,
    pub size_bytes: i64,
    pub deleted_at: Option<String>,
}

/// One item that a batch operation could not complete. `name` is
/// the human-readable label of the item (the original file name, a
/// trash name, or `#id` when no name is known) and `message` says
/// what went wrong with that item alone.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchFailure {
    pub name: String,
    pub message: String,
}

/// Result of a batch operation that may partially succeed: how many
/// items completed, plus one entry per item that failed. An `Err`
/// from the batch methods is reserved for failures before anything
/// was changed (a catalog problem, an invalid name), never for a
/// failure discovered after some items already completed, so a
/// caller never has to guess whether the work happened.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchOutcome {
    pub done: usize,
    pub failed: Vec<BatchFailure>,
}

/// Full-replace metadata edit (same contract as the Python app's dialogs).
pub struct UpdateMeta {
    pub file_id: i64,
    pub subject_name: String,
    pub chapter: Option<i64>,
    pub lesson: Option<i64>,
    pub kind: Option<String>,
    pub school_year: Option<String>,
    pub note: String,
    pub tags: Vec<String>,
}

/// Generous caps for editable metadata text, counted in chars.
/// Legitimate values sit far below these; the caps only refuse
/// unbounded payloads before any row is touched.
const MAX_SUBJECT_CHARS: usize = 120;
const MAX_SCHOOL_YEAR_CHARS: usize = 32;
const MAX_NOTE_CHARS: usize = 5000;
const MAX_TAG_CHARS: usize = 100;
const MAX_TAGS: usize = 64;

pub struct Library {
    root: PathBuf,
}

impl Library {
    pub fn new(root: PathBuf) -> Self {
        Library { root }
    }

    pub fn default_library() -> Self {
        Library {
            root: default_library_path(),
        }
    }

    /// The library selected in settings (override folder or the default).
    pub fn configured(config_dir: &Path) -> Self {
        let settings = super::settings::AppSettings::load(config_dir);
        Library::new(settings.effective_library_path())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("catalog.db")
    }

    /// Open (creating if needed) the catalog with the schema ensured.
    pub fn connect(&self) -> Result<Connection, String> {
        self.open_catalog(true)
    }

    /// Open an already-existing catalog without creating anything.
    /// A folder whose catalog is absent is an error here, never a
    /// fresh empty library: callers that distinguish a first run
    /// from a configured folder gone missing can branch on this.
    /// `connect` keeps the create-on-open behavior existing flows
    /// and test setups rely on.
    pub fn connect_existing(&self) -> Result<Connection, String> {
        self.open_catalog(false)
    }

    fn open_catalog(&self, create: bool) -> Result<Connection, String> {
        if !create && !self.db_path().is_file() {
            return Err(
                "کتابخانه در این پوشه پیدا نشد؛ پوشه‌ی کتابخانه وجود ندارد یا هنوز ساخته نشده است."
                    .to_string(),
            );
        }
        std::fs::create_dir_all(self.root.join("files")).map_err(err_text)?;
        let mut conn = db::connect(&self.db_path()).map_err(err_text)?;
        db::init_schema(&mut conn).map_err(err_text)?;
        // Opening a catalog only opens it and ensures the schema.
        // Availability flags are refreshed by the paths that report
        // them (`list_files`, `file_by_id`), so a plain open never
        // stats every stored file.
        Ok(conn)
    }

    /// One stat pass over the catalogued files: clear a row whose
    /// stored file is gone, set a row whose file is back. No
    /// hashing — presence only. Rows with a stored name that is
    /// not one plain component count as missing and are never
    /// joined onto a path.
    ///
    /// Explicit refresh for callers that report availability for
    /// the whole catalog outside a listing (a sync manifest, a
    /// catalog snapshot): they ask for the pass directly instead
    /// of paying it on every open.
    pub(crate) fn reconcile_available(&self, conn: &Connection) -> Result<(), String> {
        let mut stmt = conn
            .prepare("SELECT id, stored_name, available FROM files")
            .map_err(err_text)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);
        let files_dir = self.root.join("files");
        let mut updates: Vec<(i64, bool)> = Vec::new();
        for (id, stored_name, available) in &rows {
            let present = is_plain_stored_name(stored_name)
                && files_dir.join(stored_name).is_file();
            if present != (*available != 0) {
                updates.push((*id, present));
            }
        }
        if updates.is_empty() {
            return Ok(());
        }
        let tx = conn.unchecked_transaction().map_err(err_text)?;
        for (id, present) in &updates {
            tx.execute(
                "UPDATE files SET available = ?1 WHERE id = ?2",
                params![if *present { 1 } else { 0 }, id],
            )
            .map_err(err_text)?;
        }
        tx.commit().map_err(err_text)
    }

    pub fn summary(&self, conn: &Connection) -> Result<LibrarySummary, String> {
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .map_err(err_text)?;
        let unclassified: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE subject_id IS NULL",
                [],
                |r| r.get(0),
            )
            .map_err(err_text)?;

        let mut stmt = conn
            .prepare(
                "SELECT s.id, s.name, COUNT(f.id) FROM subjects s \
                 JOIN files f ON f.subject_id = s.id \
                 GROUP BY s.id, s.name ORDER BY s.name",
            )
            .map_err(err_text)?;
        let subjects = stmt
            .query_map([], |r| {
                Ok(SubjectCount {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    count: r.get(2)?,
                })
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);

        let mut stmt = conn
            .prepare(
                "SELECT size_bytes, COUNT(*) AS c FROM files \
                 GROUP BY sha256 HAVING c > 1",
            )
            .map_err(err_text)?;
        let groups = stmt
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        let dup_wasted_bytes: i64 = groups.iter().map(|(size, c)| (c - 1) * size).sum();

        Ok(LibrarySummary {
            library_path: self.root.to_string_lossy().into_owned(),
            total,
            unclassified,
            subjects,
            dup_wasted_bytes,
        })
    }

    pub fn list_files(&self, conn: &Connection) -> Result<Vec<FileRow>, String> {
        // Flags first (from the hash/name keys), then the full rows.
        let mut key_stmt = conn
            .prepare("SELECT id, sha256, name_norm FROM files")
            .map_err(err_text)?;
        let keys = key_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(key_stmt);
        let issues = compute_issues(&keys);

        let mut stmt = conn
            .prepare(
                "SELECT f.id, f.original_name, f.stored_name, f.size_bytes, f.sha256, \
                 f.imported_at, f.subject_id, s.name, f.chapter, f.lesson, \
                 f.school_year, f.kind, f.note, f.available \
                 FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
                 ORDER BY f.imported_at DESC, f.id DESC",
            )
            .map_err(err_text)?;
        let mut rows = stmt
            .query_map([], |r| {
                Ok(FileRow {
                    id: r.get(0)?,
                    original_name: r.get(1)?,
                    stored_name: r.get(2)?,
                    size_bytes: r.get(3)?,
                    sha256: r.get(4)?,
                    imported_at: r.get(5)?,
                    subject_id: r.get(6)?,
                    subject_name: r.get(7)?,
                    chapter: r.get(8)?,
                    lesson: r.get(9)?,
                    school_year: r.get(10)?,
                    kind: r.get(11)?,
                    note: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
                    tags: Vec::new(),
                    available: r.get::<_, i64>(13)? != 0,
                    issue: FileIssue::default(),
                })
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);

        // Reconcile the availability flag against the files just
        // read: one stat per row, one short transaction for the
        // rows whose flag is stale. A name that is not one plain
        // component never reaches a path join.
        {
            let files_dir = self.root.join("files");
            let mut updates: Vec<(i64, bool)> = Vec::new();
            for row in rows.iter_mut() {
                let present = is_plain_stored_name(&row.stored_name)
                    && files_dir.join(&row.stored_name).is_file();
                if present != row.available {
                    row.available = present;
                    updates.push((row.id, present));
                }
            }
            if !updates.is_empty() {
                let tx = conn.unchecked_transaction().map_err(err_text)?;
                for (id, present) in &updates {
                    tx.execute(
                        "UPDATE files SET available = ?1 WHERE id = ?2",
                        params![if *present { 1 } else { 0 }, id],
                    )
                    .map_err(err_text)?;
                }
                tx.commit().map_err(err_text)?;
            }
        }

        // One batched tag query for the whole listing, grouped in
        // memory. Ordering by file id then tag name keeps each
        // row's tags in name order.
        let mut tags_by_file: HashMap<i64, Vec<String>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT ft.file_id, t.name FROM tags t \
                     JOIN file_tags ft ON ft.tag_id = t.id \
                     ORDER BY ft.file_id, t.name",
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
                tags_by_file.entry(file_id).or_default().push(tag);
            }
        }
        for row in rows.iter_mut() {
            if let Some(issue) = issues.get(&row.id) {
                row.issue = issue.clone();
            }
            if let Some(tags) = tags_by_file.remove(&row.id) {
                row.tags = tags;
            }
        }

        Ok(rows)
    }

    /// Duplicate/conflict flags for one row (rules R1–R3, see
    /// `dedup`): same-hash rows are duplicates, same-normalized-name
    /// rows with a different hash are conflicts.
    fn issue_for_row(
        conn: &Connection,
        file_id: i64,
        sha256: &str,
        name_norm: &str,
    ) -> Result<FileIssue, String> {
        let mut stmt = conn
            .prepare(
                "SELECT id, name_norm FROM files \
                 WHERE sha256 = ?1 AND id <> ?2 ORDER BY id",
            )
            .map_err(err_text)?;
        let duplicates = stmt
            .query_map(params![sha256, file_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);

        let mut stmt = conn
            .prepare(
                "SELECT id FROM files \
                 WHERE name_norm = ?1 AND sha256 <> ?2 AND id <> ?3 ORDER BY id",
            )
            .map_err(err_text)?;
        let conflict_ids = stmt
            .query_map(params![name_norm, sha256, file_id], |r| r.get::<_, i64>(0))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;

        Ok(FileIssue {
            duplicate_ids: duplicates.iter().map(|(id, _)| *id).collect(),
            conflict_ids,
            same_content_different_name: duplicates
                .iter()
                .any(|(_, other_name)| other_name != name_norm),
        })
    }

    /// One catalogued file by id, in the same shape `list_files`
    /// returns, without reading or statting the rest of the
    /// library. Flags come from targeted lookups on the row's
    /// hash and normalized name, tags from one per-file query,
    /// and the availability flag is refreshed for this row alone
    /// (one stat, persisted only when stale). Returns `Ok(None)`
    /// when no row carries the id.
    pub fn file_by_id(
        &self,
        conn: &Connection,
        file_id: i64,
    ) -> Result<Option<FileRow>, String> {
        let found = conn
            .query_row(
                "SELECT f.id, f.original_name, f.stored_name, f.size_bytes, f.sha256, \
                 f.imported_at, f.subject_id, s.name, f.chapter, f.lesson, \
                 f.school_year, f.kind, f.note, f.available, f.name_norm \
                 FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
                 WHERE f.id = ?1",
                params![file_id],
                |r| {
                    Ok((
                        FileRow {
                            id: r.get(0)?,
                            original_name: r.get(1)?,
                            stored_name: r.get(2)?,
                            size_bytes: r.get(3)?,
                            sha256: r.get(4)?,
                            imported_at: r.get(5)?,
                            subject_id: r.get(6)?,
                            subject_name: r.get(7)?,
                            chapter: r.get(8)?,
                            lesson: r.get(9)?,
                            school_year: r.get(10)?,
                            kind: r.get(11)?,
                            note: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
                            tags: Vec::new(),
                            available: r.get::<_, i64>(13)? != 0,
                            issue: FileIssue::default(),
                        },
                        r.get::<_, String>(14)?,
                    ))
                },
            )
            .optional()
            .map_err(err_text)?;
        let Some((mut row, name_norm)) = found else {
            return Ok(None);
        };

        let issue = Self::issue_for_row(conn, row.id, &row.sha256, &name_norm)?;
        row.issue = issue;

        {
            let mut stmt = conn
                .prepare(
                    "SELECT t.name FROM tags t \
                     JOIN file_tags ft ON ft.tag_id = t.id \
                     WHERE ft.file_id = ?1 ORDER BY t.name",
                )
                .map_err(err_text)?;
            row.tags = stmt
                .query_map(params![row.id], |r| r.get::<_, String>(0))
                .map_err(err_text)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(err_text)?;
        }

        let files_dir = self.root.join("files");
        let present = is_plain_stored_name(&row.stored_name)
            && files_dir.join(&row.stored_name).is_file();
        if present != row.available {
            row.available = present;
            conn.execute(
                "UPDATE files SET available = ?1 WHERE id = ?2",
                params![if present { 1 } else { 0 }, row.id],
            )
            .map_err(err_text)?;
        }

        Ok(Some(row))
    }

    /// Replace one file's editable metadata in a single transaction.
    pub fn update_meta(
        &self,
        conn: &mut Connection,
        meta: &UpdateMeta,
    ) -> Result<FileRow, String> {
        // Bounds first: chapter/lesson are 1-based when present,
        // and every text field has a generous length cap. An
        // empty subject stays legitimate (it clears the subject,
        // leaving the file unclassified, as before); an empty or
        // unknown kind is refused by the resolve below.
        if meta.chapter.is_some_and(|c| c < 1) || meta.lesson.is_some_and(|l| l < 1) {
            return Err("شماره‌ی فصل و درس باید از ۱ به بالا باشد".to_string());
        }
        if meta.subject_name.trim().chars().count() > MAX_SUBJECT_CHARS {
            return Err("نام درس بیش از حد طولانی است".to_string());
        }
        if meta
            .school_year
            .as_deref()
            .is_some_and(|y| y.chars().count() > MAX_SCHOOL_YEAR_CHARS)
        {
            return Err("سال تحصیلی بیش از حد طولانی است".to_string());
        }
        if meta.note.chars().count() > MAX_NOTE_CHARS {
            return Err("یادداشت بیش از حد طولانی است".to_string());
        }
        if meta.tags.len() > MAX_TAGS
            || meta
                .tags
                .iter()
                .any(|t| t.chars().count() > MAX_TAG_CHARS)
        {
            return Err("برچسب‌ها بیش از حد طولانی یا زیاد هستند".to_string());
        }
        let kind = db::resolve_kind(meta.kind.as_deref().unwrap_or(""))
            .ok_or_else(|| "نوع فایل معتبر نیست".to_string())?;

        let tx = conn.transaction().map_err(err_text)?;
        let original_name: String = tx
            .query_row(
                "SELECT original_name FROM files WHERE id = ?1",
                params![meta.file_id],
                |r| r.get(0),
            )
            .map_err(|_| "فایل پیدا نشد".to_string())?;

        let trimmed_subject = meta.subject_name.trim();
        let subject_id: Option<i64> = if trimmed_subject.is_empty() {
            None
        } else {
            db::get_or_create(&tx, "subjects", trimmed_subject).map_err(err_text)?
        };

        tx.execute(
            "UPDATE files SET subject_id = ?1, chapter = ?2, lesson = ?3, \
             kind = ?4, school_year = ?5, note = ?6 WHERE id = ?7",
            params![
                subject_id,
                meta.chapter,
                meta.lesson,
                kind,
                meta.school_year,
                meta.note,
                meta.file_id
            ],
        )
        .map_err(err_text)?;

        tx.execute(
            "DELETE FROM file_tags WHERE file_id = ?1",
            params![meta.file_id],
        )
        .map_err(err_text)?;
        for tag in &meta.tags {
            if let Some(tag_id) = db::get_or_create(&tx, "tags", tag).map_err(err_text)? {
                tx.execute(
                    "INSERT OR IGNORE INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
                    params![meta.file_id, tag_id],
                )
                .map_err(err_text)?;
            }
        }

        // Confirmed subject → learned token votes (pre-fill memory only).
        if let Some(subject_id) = subject_id {
            super::suggest::vote_tokens(&tx, &original_name, subject_id).map_err(err_text)?;
        }
        db::log(&tx, "edit", &original_name).map_err(err_text)?;
        tx.commit().map_err(err_text)?;

        // Read back only the edited row: its tags and issue flags
        // come from targeted lookups, and only its own
        // availability flag is refreshed.
        self.file_by_id(conn, meta.file_id)?
            .ok_or_else(|| "فایل پیدا نشد".to_string())
    }

    /// Seed a small synthetic study library (empty catalogs only).
    /// Writes real files with real SHA-256 hashes through the same
    /// schema the Python app uses, including one exact-duplicate pair
    /// and one same-name conflict pair so flagging can be seen working.
    pub fn seed_sample(&self, conn: &mut Connection) -> Result<usize, String> {
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .map_err(err_text)?;
        if count > 0 {
            return Err(
                "کتابخانه خالی نیست — کتابخانه‌ی نمونه فقط روی کتابخانه‌ی خالی ساخته می‌شود."
                    .to_string(),
            );
        }

        let files_dir = self.root.join("files");
        // Every file written while the seed transaction is open is
        // tracked: if any step fails, the transaction rolls the
        // rows back and the tracked files are removed here, so a
        // failed seed leaves neither rows nor files behind and a
        // retry starts clean. Temp names are the importer's unique
        // ones, so a concurrent seed attempt cannot collide.
        let mut created: Vec<PathBuf> = Vec::new();
        let seeded = (|| -> Result<(), String> {
            let tx = conn.transaction().map_err(err_text)?;
            for spec in SAMPLE.iter() {
                let tmp_path = import_temp_path(&files_dir);
                created.push(tmp_path.clone());
                std::fs::write(&tmp_path, spec.content).map_err(err_text)?;
                let sha = sha256_hex(spec.content.as_bytes());
                let size = spec.content.len() as i64;

                let subject_id: Option<i64> = match spec.subject {
                    Some(name) => {
                        db::get_or_create(&tx, "subjects", name).map_err(err_text)?
                    }
                    None => None,
                };

                let id = next_free_file_id(&tx, &files_dir)?;
                tx.execute(
                    "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
                     sha256, imported_at, subject_id, chapter, lesson, school_year, \
                     kind, note, available) \
                     VALUES (?1, '', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1)",
                    params![
                        id,
                        spec.original_name,
                        match_key(spec.original_name),
                        size,
                        sha,
                        spec.imported_at,
                        subject_id,
                        spec.chapter,
                        spec.lesson,
                        spec.school_year,
                        spec.kind,
                        spec.note,
                    ],
                )
                .map_err(err_text)?;

                let ext = spec
                    .original_name
                    .rsplit('.')
                    .next()
                    .filter(|e| !e.is_empty())
                    .unwrap_or("txt");
                let stored_name = format!("{id:06}.{ext}");
                let dest_path = files_dir.join(&stored_name);
                if dest_path.exists() {
                    // Never overwrite whatever is already at the
                    // target (an orphan file, a blocking folder).
                    // The target is not tracked for cleanup, so
                    // the failure path below cannot remove it;
                    // only files this seed attempt created are.
                    return Err("نام ذخیره‌شده‌ی مقصد از قبل وجود دارد".to_string());
                }
                created.push(dest_path.clone());
                std::fs::rename(&tmp_path, &dest_path).map_err(err_text)?;
                tx.execute(
                    "UPDATE files SET stored_name = ?1 WHERE id = ?2",
                    params![stored_name, id],
                )
                .map_err(err_text)?;

                for tag in spec.tags {
                    if let Some(tag_id) =
                        db::get_or_create(&tx, "tags", tag).map_err(err_text)?
                    {
                        tx.execute(
                            "INSERT OR IGNORE INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
                            params![id, tag_id],
                        )
                        .map_err(err_text)?;
                    }
                }
            }
            db::log(&tx, "seed_sample", &format!("{} files", SAMPLE.len()))
                .map_err(err_text)?;
            tx.commit().map_err(err_text)
        })();
        if seeded.is_err() {
            for path in &created {
                let _ = std::fs::remove_file(path);
            }
        }
        seeded?;
        Ok(SAMPLE.len())
    }

    /// List what waits in the trash, newest first. Entries are
    /// keyed by the sidecar file name on disk: a sidecar whose
    /// JSON is unreadable still surfaces (with the trash file
    /// name as its display name), and a trash file with no
    /// sidecar at all surfaces too, so every waiting file can be
    /// purged. Metadata text inside a sidecar is display data
    /// only; paths are always built from names read off disk.
    pub fn list_trash(&self) -> Vec<TrashEntry> {
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");
        let mut entries: Vec<TrashEntry> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Ok(read) = std::fs::read_dir(&meta_dir) {
            for item in read.flatten() {
                let path = item.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(trash_name) = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                else {
                    continue;
                };
                if trash_name.is_empty() || !seen.insert(trash_name.clone()) {
                    continue;
                }
                let parsed = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
                let Some(v) = parsed else {
                    // Corrupt or unreadable sidecar: surface the
                    // entry from the file name alone.
                    let size_bytes = if is_plain_stored_name(&trash_name) {
                        std::fs::metadata(trash_dir.join(&trash_name))
                            .map(|md| md.len() as i64)
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    entries.push(TrashEntry {
                        trash_name: trash_name.clone(),
                        original_name: trash_name.clone(),
                        stored_name: trash_name,
                        subject_name: None,
                        kind: None,
                        size_bytes,
                        deleted_at: None,
                    });
                    continue;
                };
                let get_str = |keys: &[&str]| -> Option<String> {
                    keys.iter()
                        .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(str::to_string))
                };
                let stored_name = get_str(&["stored_name"]).unwrap_or_default();
                let mut size_bytes = v
                    .get("size_bytes")
                    .or_else(|| v.get("size"))
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0);
                if size_bytes == 0 && is_plain_stored_name(&trash_name) {
                    if let Ok(md) = std::fs::metadata(trash_dir.join(&trash_name)) {
                        size_bytes = md.len() as i64;
                    }
                }
                entries.push(TrashEntry {
                    trash_name: trash_name.clone(),
                    original_name: get_str(&["original_name", "name"])
                        .unwrap_or_else(|| stored_name.clone()),
                    stored_name,
                    subject_name: get_str(&["subject", "subject_name"]),
                    kind: get_str(&["kind"]),
                    size_bytes,
                    deleted_at: get_str(&["deleted_at", "deleted", "ts"]),
                });
            }
        }

        // Trash files with no sidecar (or with the sidecar folder
        // gone entirely) still list, so they can be purged.
        if let Ok(read) = std::fs::read_dir(&trash_dir) {
            for item in read.flatten() {
                let name = item.file_name().to_string_lossy().into_owned();
                if name.is_empty() || !seen.insert(name.clone()) {
                    continue;
                }
                let is_file = item
                    .file_type()
                    .map(|ft| ft.is_file())
                    .unwrap_or_else(|_| item.path().is_file());
                if !is_file {
                    continue;
                }
                let size_bytes = std::fs::metadata(item.path())
                    .map(|md| md.len() as i64)
                    .unwrap_or(0);
                entries.push(TrashEntry {
                    trash_name: name.clone(),
                    original_name: name.clone(),
                    stored_name: name,
                    subject_name: None,
                    kind: None,
                    size_bytes,
                    deleted_at: None,
                });
            }
        }

        entries.sort_by(|a, b| {
            b.deleted_at
                .cmp(&a.deleted_at)
                .then_with(|| a.trash_name.cmp(&b.trash_name))
        });
        entries
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSuggestion {
    pub file_id: i64,
    pub subject: Option<String>,
    pub chapter: Option<i64>,
    pub lesson: Option<i64>,
    pub kind: Option<String>,
    pub tags: Vec<String>,
    /// Confidence band of a content-detected subject: high/medium/low.
    pub subject_confidence: Option<String>,
    /// Where the subject suggestion came from: content / filename.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedDuplicate {
    pub name: String,
    pub duplicate_of: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub imported: Vec<ImportSuggestion>,
    pub skipped: Vec<SkippedDuplicate>,
    pub failed: Vec<String>,
    /// Input paths that produced no file at all (a symlinked
    /// folder, a missing path), reported instead of dropped
    /// silently. Additive field: older payload consumers simply
    /// do not read it.
    #[serde(default)]
    pub skipped_paths: Vec<String>,
}

fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Streaming SHA-256 of a whole file (the dedup key).
pub fn hash_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(err_text)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(err_text)?;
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
}

/// Executable and script extensions refused at import, matching
/// the blocklist applied to LAN uploads and package members.
/// A refused name is reported in `ImportReport.failed`, the same
/// place package members land.
const BLOCKED_IMPORT_EXTS: &[&str] = &[
    ".exe", ".dll", ".sys", ".drv", ".com", ".scr", ".cpl", ".ocx", ".bat", ".cmd", ".ps1",
    ".psm1", ".psd1", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".hta", ".msi", ".msp",
    ".msm", ".apk", ".appx", ".appxbundle", ".msix", ".msixbundle", ".gadget", ".jar", ".py",
    ".pyw", ".pyc", ".sh", ".bash", ".zsh", ".pl", ".rb", ".php", ".reg", ".inf", ".lnk",
    ".pif", ".application", ".scf", ".sct",
];

fn has_blocked_import_extension(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']).to_lowercase();
    match trimmed.rfind('.') {
        Some(dot) if dot > 0 => BLOCKED_IMPORT_EXTS.contains(&&trimmed[dot..]),
        _ => false,
    }
}

/// Counter making every import temp name unique within the
/// process, even for back-to-back imports on different threads;
/// the pid and a nanosecond stamp separate processes.
static IMPORT_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn import_temp_path(files_dir: &Path) -> PathBuf {
    let counter = IMPORT_TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    files_dir.join(format!(
        ".imp_tmp_{}-{counter}-{nanos}",
        std::process::id()
    ))
}

/// Extension for a generated stored name. Only a plain
/// alphanumeric suffix survives, so a crafted original name
/// cannot smuggle path separators into the stored name.
fn sanitized_import_extension(original_name: &str) -> String {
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

/// The numeric prefix of a generated stored name (`000123` in
/// `000123.pdf`), or None for any other name. Generated names pad
/// the id to at least six digits, so a shorter digit run is not
/// one of ours.
fn numeric_file_prefix(name: &str) -> Option<i64> {
    let stem = name.split('.').next()?;
    if stem.len() < 6 || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    stem.parse().ok()
}

/// Highest numeric prefix among the regular files in `files_dir`.
/// A plain `INTEGER PRIMARY KEY` reuses the largest deleted id,
/// so a file left behind without a catalog row (an orphan) can
/// share its `{id:06}` prefix with the next allocation; basing
/// the next id on this scan keeps generated names clear of every
/// file already on disk. Directories do not count: they are not
/// orphan files to preserve, and a blocking directory still
/// refuses its exact target at the destination-exists check.
fn highest_file_prefix(files_dir: &Path) -> i64 {
    let Ok(read) = std::fs::read_dir(files_dir) else {
        return 0;
    };
    let mut highest = 0i64;
    for entry in read.flatten() {
        let is_file = entry
            .file_type()
            .map(|t| t.is_file())
            .unwrap_or_else(|_| entry.path().is_file());
        if !is_file {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(prefix) = numeric_file_prefix(&name) {
            highest = highest.max(prefix);
        }
    }
    highest
}

/// Next file id above both the catalog maximum and every numeric
/// file prefix on disk, so the generated `{id:06}` name cannot
/// collide with an orphan file. Callers insert the id explicitly
/// (the schema is unchanged) and still refuse an occupied
/// destination before renaming, which covers the race between
/// the scan and the rename.
pub(crate) fn next_free_file_id(conn: &Connection, files_dir: &Path) -> Result<i64, String> {
    let db_max: i64 = conn
        .query_row("SELECT COALESCE(MAX(id), 0) FROM files", [], |r| r.get(0))
        .map_err(err_text)?;
    Ok(db_max.max(highest_file_prefix(files_dir)) + 1)
}

/// Expand picker paths (files and/or folders) into a flat file
/// list plus the paths that produced nothing. Folders walk
/// recursively, sorted by name; dotfiles and dot-directories
/// are skipped by design. Symlinked folders are never followed
/// (a link cycle must not loop); a symlink to a file imports
/// as its content. Skipped paths are reported, never dropped
/// silently.
fn collect_import_files(paths: &[String]) -> (Vec<PathBuf>, Vec<String>) {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, skipped: &mut Vec<String>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            skipped.push(dir.to_string_lossy().into_owned());
            return;
        };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs: Vec<PathBuf> = Vec::new();
        for entry in &entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if file_type.is_symlink() {
                if path.is_dir() || !path.is_file() {
                    skipped.push(path.to_string_lossy().into_owned());
                } else {
                    out.push(path);
                }
            } else if file_type.is_file() {
                out.push(path);
            } else if file_type.is_dir() {
                subdirs.push(path);
            }
        }
        for path in &subdirs {
            walk(path, out, skipped);
        }
    }

    let mut out = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for p in paths {
        let path = PathBuf::from(p);
        match std::fs::symlink_metadata(&path) {
            Ok(md) if md.file_type().is_symlink() => {
                if path.is_dir() || !path.is_file() {
                    skipped.push(path.to_string_lossy().into_owned());
                } else {
                    out.push(path);
                }
            }
            Ok(md) if md.is_dir() => walk(&path, &mut out, &mut skipped),
            Ok(md) if md.is_file() => out.push(path),
            _ => skipped.push(p.clone()),
        }
    }
    (out, skipped)
}

/// A free trash filename for `stored_name` (`000001.pdf`, then
/// `000001~1.pdf`, `000001~2.pdf`, …) inside the trash folder.
fn trash_candidate_name(stored_name: &str, trash_files: &Path) -> String {
    let (stem, ext) = match stored_name.rfind('.') {
        Some(dot) if dot > 0 => (&stored_name[..dot], &stored_name[dot..]),
        _ => (stored_name, ""),
    };
    let mut candidate = stored_name.to_string();
    let mut n = 1;
    while trash_files.join(&candidate).exists() {
        candidate = format!("{stem}~{n}{ext}");
        n += 1;
    }
    candidate
}

/// Like `trash_candidate_name`, but also avoids names claimed
/// earlier in the same batch (two rows can share a stored name
/// in a hand-edited catalog).
fn trash_candidate_name_avoiding(
    stored_name: &str,
    trash_files: &Path,
    claimed: &HashSet<String>,
) -> String {
    let (stem, ext) = match stored_name.rfind('.') {
        Some(dot) if dot > 0 => (&stored_name[..dot], &stored_name[dot..]),
        _ => (stored_name, ""),
    };
    let mut candidate = trash_candidate_name(stored_name, trash_files);
    let mut n = 1;
    while claimed.contains(&candidate) {
        candidate = format!("{stem}~{n}{ext}");
        n += 1;
    }
    candidate
}

impl Library {
    /// Import picker paths into the library: copy in → verify size →
    /// hash → duplicate-skip → store under a generated name → insert.
    ///
    /// The subject is NEVER stored here (classification-first): rows land
    /// with `subject_id = NULL` and the filename suggestion travels back
    /// in the report as pre-fill for the review dialog. Chapter/lesson/
    /// kind hints from the filename ARE stored, exactly like the Python
    /// importer's filename heuristic. One bad file never stops the batch.
    pub fn import_paths(
        &self,
        conn: &mut Connection,
        paths: &[String],
        school_year: Option<String>,
        detect: bool,
        keep_duplicate: bool,
    ) -> Result<ImportReport, String> {
        let (sources, skipped_paths) = collect_import_files(paths);

        let mut stmt = conn
            .prepare("SELECT name FROM subjects ORDER BY name")
            .map_err(err_text)?;
        let subject_names = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);
        let active = super::suggest::active_subjects(&subject_names);
        let learned = super::suggest::load_learned_hints(conn).map_err(err_text)?;
        // Stamp the school year like the Python importer (caller may
        // override; LAN uploads pass None and get today's label here).
        let stamp_year = school_year.unwrap_or_else(super::schoolyear::current_school_year);

        let files_dir = self.root.join("files");
        let mut report = ImportReport {
            skipped_paths,
            ..ImportReport::default()
        };

        // Per file, with no transaction held across filesystem
        // work: copy to a unique temp name, hash, then a short
        // IMMEDIATE transaction decides skip / repair / insert.
        // A new row lands first with an empty stored name and
        // the real row id from SQLite; the temp file is renamed
        // to the id-based stored name only after that commit,
        // and a failed rename removes the placeholder row and
        // the temp file. Cleanup therefore only ever touches
        // files belonging to the same import attempt.
        for src in &sources {
            let Some(file_name_os) = src.file_name() else {
                continue;
            };
            let original_name = file_name_os.to_string_lossy().into_owned();
            if has_blocked_import_extension(&original_name) {
                report.failed.push(original_name);
                continue;
            }
            let tmp_path = import_temp_path(&files_dir);

            if std::fs::copy(src, &tmp_path).is_err() {
                let _ = std::fs::remove_file(&tmp_path);
                report.failed.push(original_name);
                continue;
            }
            let src_len = std::fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            let tmp_len = std::fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
            if src_len != tmp_len {
                let _ = std::fs::remove_file(&tmp_path);
                report.failed.push(original_name);
                continue;
            }
            let sha = match hash_file(&tmp_path) {
                Ok(s) => s,
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    report.failed.push(original_name);
                    continue;
                }
            };

            // Filename hints and (opt-in) content hints, computed
            // before the short transaction so no lock is held
            // across a sample-text read.
            let stem = super::suggest::stem_of(&original_name);
            let base_suggestion =
                super::suggest::suggest_from_filename(stem, &active, &learned);
            let mut stored_chapter = base_suggestion.chapter;
            let mut stored_lesson = base_suggestion.lesson;
            let mut stored_kind = base_suggestion.kind.clone();
            let mut suggestion_subject = base_suggestion.subject.clone();
            let mut suggestion_confidence: Option<String> = None;
            let mut suggestion_source: Option<String> = None;
            if detect {
                // Content evidence (opt-in): confident text chapter/
                // lesson/kind are stored over the filename hints; the
                // subject only ever travels as a review suggestion.
                let sample = super::detect::sample_text(src);
                let det = super::detect::detect(&sample, stem, &active);
                if let Some(dc) = det.chapter {
                    if det.field_confidence.get("chapter").copied().unwrap_or(0.0) >= 0.75 {
                        stored_chapter = Some(dc);
                    }
                }
                if let Some(dl) = det.lesson {
                    if det.field_confidence.get("lesson").copied().unwrap_or(0.0) >= 0.75 {
                        stored_lesson = Some(dl);
                    }
                }
                if let Some(dk) = &det.kind {
                    if det.field_confidence.get("kind").copied().unwrap_or(0.0) >= 0.65 {
                        stored_kind = Some(dk.clone());
                    }
                }
                if let Some(ds) = &det.subject {
                    suggestion_subject = Some(ds.clone());
                    if det.source == "content" || det.source == "filename" {
                        suggestion_source = Some(det.source.clone());
                        let band = super::detect::confidence_band(
                            det.field_confidence.get("subject").copied().unwrap_or(0.0),
                        );
                        suggestion_confidence = Some(band.to_string());
                    }
                }
            }

            // Short allocating transaction: duplicate decision
            // plus, for a new file, the placeholder row whose
            // real id names the stored file. A present duplicate
            // wins as a skip; when every matching row is missing
            // on disk, the first plainly-named one is a repair
            // target instead of a skip.
            enum ImportDecision {
                Skip(String),
                Repair {
                    id: i64,
                    stored_name: String,
                    subject: Option<String>,
                    chapter: Option<i64>,
                    lesson: Option<i64>,
                    kind: Option<String>,
                },
                Inserted(i64),
            }
            let decision = (|| -> Result<ImportDecision, String> {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(err_text)?;
                let mut stmt = tx
                    .prepare(
                        "SELECT f.id, f.stored_name, f.original_name, s.name, f.chapter, \
                         f.lesson, f.kind FROM files f \
                         LEFT JOIN subjects s ON s.id = f.subject_id \
                         WHERE f.sha256 = ?1 ORDER BY f.id",
                    )
                    .map_err(err_text)?;
                let existing_rows = stmt
                    .query_map(params![sha], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                        ))
                    })
                    .map_err(err_text)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err_text)?;
                drop(stmt);
                let mut duplicate_of: Option<String> = None;
                let mut repair_target: Option<(i64, String, Option<String>, Option<i64>, Option<i64>, Option<String>)> = None;
                for (rid, rstored, rorig, rsubject, rchapter, rlesson, rkind) in &existing_rows {
                    if !is_plain_stored_name(rstored) {
                        continue;
                    }
                    if files_dir.join(rstored).is_file() {
                        duplicate_of = Some(rorig.clone());
                        break;
                    }
                    if repair_target.is_none() {
                        repair_target = Some((
                            *rid,
                            rstored.clone(),
                            rsubject.clone(),
                            *rchapter,
                            *rlesson,
                            rkind.clone(),
                        ));
                    }
                }
                if let Some(duplicate_of) = duplicate_of {
                    if !keep_duplicate {
                        tx.execute(
                            "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                             VALUES (?1, ?2, ?3, ?4)",
                            params![now_iso(), sha, tmp_len as i64, original_name],
                        )
                        .map_err(err_text)?;
                        tx.commit().map_err(err_text)?;
                        return Ok(ImportDecision::Skip(duplicate_of));
                    }
                } else if let Some((rid, rstored, rsubject, rchapter, rlesson, rkind)) =
                    repair_target
                {
                    tx.commit().map_err(err_text)?;
                    return Ok(ImportDecision::Repair {
                        id: rid,
                        stored_name: rstored,
                        subject: rsubject,
                        chapter: rchapter,
                        lesson: rlesson,
                        kind: rkind,
                    });
                }
                // Explicit id above both the catalog maximum and
                // every numeric prefix on disk: SQLite alone may
                // reuse a deleted id whose orphan file is still
                // sitting at the generated stored name.
                let id = next_free_file_id(&tx, &files_dir)?;
                tx.execute(
                    "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
                     sha256, imported_at, subject_id, chapter, lesson, school_year, kind, \
                     note, available) \
                     VALUES (?1, '', ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10, '', 0)",
                    params![
                        id,
                        original_name,
                        match_key(&original_name),
                        tmp_len as i64,
                        sha,
                        now_iso(),
                        stored_chapter,
                        stored_lesson,
                        stamp_year,
                        stored_kind,
                    ],
                )
                .map_err(err_text)?;
                tx.commit().map_err(err_text)?;
                Ok(ImportDecision::Inserted(id))
            })();
            let decision = match decision {
                Ok(d) => d,
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    report.failed.push(original_name);
                    continue;
                }
            };
            match decision {
                ImportDecision::Skip(duplicate_of) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    report.skipped.push(SkippedDuplicate {
                        name: original_name,
                        duplicate_of,
                    });
                }
                ImportDecision::Repair {
                    id,
                    stored_name,
                    subject,
                    chapter,
                    lesson,
                    kind,
                } => {
                    let dest = files_dir.join(&stored_name);
                    if std::fs::rename(&tmp_path, &dest).is_err() {
                        let _ = std::fs::remove_file(&tmp_path);
                        report.failed.push(original_name);
                        continue;
                    }
                    if conn
                        .execute(
                            "UPDATE files SET available = 1 WHERE id = ?1",
                            params![id],
                        )
                        .is_err()
                    {
                        let _ = std::fs::remove_file(&dest);
                        report.failed.push(original_name);
                        continue;
                    }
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
                ImportDecision::Inserted(id) => {
                    let stored_name = format!(
                        "{id:06}{}",
                        sanitized_import_extension(&original_name)
                    );
                    let dest = files_dir.join(&stored_name);
                    if dest.exists() {
                        // Defense in depth: never overwrite a file
                        // that appeared at the target after the id
                        // was allocated. The orphan stays untouched
                        // and only this attempt's temp file and
                        // placeholder row are removed.
                        let _ = std::fs::remove_file(&tmp_path);
                        let _ = conn.execute(
                            "DELETE FROM files WHERE id = ?1",
                            params![id],
                        );
                        report.failed.push(original_name);
                        continue;
                    }
                    if std::fs::rename(&tmp_path, &dest).is_err() {
                        let _ = std::fs::remove_file(&tmp_path);
                        let _ = conn.execute(
                            "DELETE FROM files WHERE id = ?1",
                            params![id],
                        );
                        report.failed.push(original_name);
                        continue;
                    }
                    if conn
                        .execute(
                            "UPDATE files SET stored_name = ?1, available = 1 WHERE id = ?2",
                            params![stored_name, id],
                        )
                        .is_err()
                    {
                        let _ = std::fs::remove_file(&dest);
                        let _ = conn.execute(
                            "DELETE FROM files WHERE id = ?1",
                            params![id],
                        );
                        report.failed.push(original_name);
                        continue;
                    }
                    report.imported.push(ImportSuggestion {
                        file_id: id,
                        subject: suggestion_subject,
                        chapter: stored_chapter,
                        lesson: stored_lesson,
                        kind: stored_kind,
                        tags: Vec::new(),
                        subject_confidence: suggestion_confidence,
                        source: suggestion_source,
                    });
                }
            }
        }

        db::log(conn, "import", &format!("{} files", report.imported.len()))
            .map_err(err_text)?;
        Ok(report)
    }

    /// Move files to the trash (physical move + metadata sidecar),
    /// mirroring the Python app's `.trash` / `.trash_meta` layout.
    pub fn delete_files(
        &self,
        conn: &mut Connection,
        ids: &[i64],
    ) -> Result<BatchOutcome, String> {
        if ids.is_empty() {
            return Ok(BatchOutcome::default());
        }
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");
        std::fs::create_dir_all(&trash_dir).map_err(err_text)?;
        std::fs::create_dir_all(&meta_dir).map_err(err_text)?;

        // Phase 1: read and validate everything before any
        // filesystem move. A stored name that is not one plain
        // component refuses the whole call here, while nothing
        // has moved yet. Duplicate ids are processed once.
        struct PendingDelete {
            id: i64,
            display_name: String,
            src_path: PathBuf,
            trash_path: PathBuf,
            sidecar_path: PathBuf,
            sidecar_text: String,
            moved_file: bool,
            sidecar_written: bool,
        }
        let mut pending: Vec<PendingDelete> = Vec::new();
        let mut failed: Vec<BatchFailure> = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();
        let mut claimed_trash: HashSet<String> = HashSet::new();
        for id in ids {
            if !seen_ids.insert(*id) {
                continue;
            }
            let row = conn
                .query_row(
                    "SELECT stored_name, original_name, size_bytes, subject_id, \
                     chapter, lesson, school_year, kind, note, imported_at \
                     FROM files WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, Option<String>>(7)?,
                            r.get::<_, Option<String>>(8)?,
                            r.get::<_, String>(9)?,
                        ))
                    },
                )
                .optional()
                .map_err(err_text)?;
            let Some((stored_name, original_name, size_bytes, subject_id, chapter, lesson, school_year, kind, note, imported_at)) = row
            else {
                failed.push(BatchFailure {
                    name: format!("#{id}"),
                    message: "فایل پیدا نشد".to_string(),
                });
                continue;
            };
            if !is_plain_stored_name(&stored_name) {
                return Err(format!(
                    "نام ذخیره‌شده‌ی نامعتبر در کاتالوگ: {original_name}"
                ));
            }

            let subject_name: Option<String> = match subject_id {
                Some(sid) => conn
                    .query_row("SELECT name FROM subjects WHERE id = ?1", params![sid], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(err_text)?,
                None => None,
            };
            let tags: Vec<String> = {
                let mut stmt = conn
                    .prepare(
                        "SELECT t.name FROM tags t JOIN file_tags ft ON ft.tag_id = t.id \
                         WHERE ft.file_id = ?1 ORDER BY t.name",
                    )
                    .map_err(err_text)?;
                let collected = stmt
                    .query_map(params![id], |r| r.get::<_, String>(0))
                    .map_err(err_text)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err_text)?;
                collected
            };

            let trash_name =
                trash_candidate_name_avoiding(&stored_name, &trash_dir, &claimed_trash);
            claimed_trash.insert(trash_name.clone());

            let sidecar = serde_json::json!({
                "trash_name": trash_name,
                "stored_name": stored_name,
                "original_name": original_name,
                "size_bytes": size_bytes,
                "subject": subject_name,
                "chapter": chapter,
                "lesson": lesson,
                "school_year": school_year,
                "kind": kind,
                "note": note.unwrap_or_default(),
                "tags": tags,
                "imported_at": imported_at,
                "deleted_at": now_iso(),
            });
            let sidecar_text = serde_json::to_string_pretty(&sidecar).map_err(err_text)?;
            pending.push(PendingDelete {
                id: *id,
                display_name: original_name.clone(),
                src_path: files_dir.join(&stored_name),
                trash_path: trash_dir.join(&trash_name),
                sidecar_path: meta_dir.join(format!("{trash_name}.json")),
                sidecar_text,
                moved_file: false,
                sidecar_written: false,
            });
        }

        // Phase 2: move files one by one. A failed move undoes
        // only its own file (rename back, drop a written
        // sidecar) and never strands the rest of the batch.
        let undo_move = |item: &PendingDelete| {
            if item.moved_file && item.trash_path.is_file() && !item.src_path.exists() {
                let _ = std::fs::rename(&item.trash_path, &item.src_path);
            }
            if item.sidecar_written {
                let _ = std::fs::remove_file(&item.sidecar_path);
            }
        };
        let mut done: Vec<PendingDelete> = Vec::new();
        for mut item in pending {
            let step = (|| -> Result<(), String> {
                if item.src_path.exists() {
                    std::fs::rename(&item.src_path, &item.trash_path).map_err(err_text)?;
                    item.moved_file = true;
                }
                std::fs::write(&item.sidecar_path, &item.sidecar_text).map_err(err_text)?;
                item.sidecar_written = true;
                Ok(())
            })();
            match step {
                Ok(()) => done.push(item),
                Err(e) => {
                    undo_move(&item);
                    failed.push(BatchFailure {
                        name: item.display_name.clone(),
                        message: e,
                    });
                }
            }
        }

        // Phase 3: one short transaction removes the rows of
        // the files that moved. If it fails, every completed
        // move is undone, so rows and files stay consistent.
        let moved = done.len();
        let db_result = (|| -> Result<(), String> {
            let tx = conn.transaction().map_err(err_text)?;
            for item in &done {
                tx.execute("DELETE FROM files WHERE id = ?1", params![item.id])
                    .map_err(err_text)?;
            }
            db::log(&tx, "delete_to_trash", &format!("{moved} files")).map_err(err_text)?;
            tx.commit().map_err(err_text)
        })();
        if let Err(e) = db_result {
            // The row-removal transaction failed, so the moves are
            // undone and every moved file is reported as failed
            // with that cause instead of an error: some files were
            // already moved (and moved back), so the caller needs
            // the per-item outcome of what was attempted.
            for item in &done {
                undo_move(item);
                failed.push(BatchFailure {
                    name: item.display_name.clone(),
                    message: e.clone(),
                });
            }
            return Ok(BatchOutcome {
                done: 0,
                failed,
            });
        }
        Ok(BatchOutcome {
            done: moved,
            failed,
        })
    }

    /// Restore trash entries (by trash name) back into the library.
    pub fn restore_trash(
        &self,
        conn: &mut Connection,
        trash_names: &[String],
    ) -> Result<BatchOutcome, String> {
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");

        // Phase 1: read, parse and validate every entry before
        // any file moves. The supplied trash name and the
        // sidecar stored name must each be one plain component;
        // anything else refuses the whole call while the trash
        // is still untouched. An entry whose sidecar is missing
        // or unreadable, or whose trash file is gone, is
        // reported as failed and left in the trash.
        struct PendingRestore {
            trash_name: String,
            trash_path: PathBuf,
            sidecar_path: PathBuf,
            original_name: String,
            orig_stored: String,
            subject: Option<String>,
            chapter: Option<i64>,
            lesson: Option<i64>,
            school_year: Option<String>,
            kind: Option<String>,
            note: String,
            imported_at: String,
            tags: Vec<String>,
            size_bytes: i64,
            sha: String,
        }
        let mut pending: Vec<PendingRestore> = Vec::new();
        let mut failed: Vec<BatchFailure> = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        for name in trash_names {
            if !is_plain_stored_name(name) {
                return Err(format!("نام نامعتبر در زباله: {name}"));
            }
            if !seen_names.insert(name.clone()) {
                continue;
            }
            let sidecar_path = meta_dir.join(format!("{name}.json"));
            let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
                failed.push(BatchFailure {
                    name: name.clone(),
                    message: "شناسنامه‌ی زباله خوانده نشد".to_string(),
                });
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                failed.push(BatchFailure {
                    name: name.clone(),
                    message: "شناسنامه‌ی زباله معتبر نیست".to_string(),
                });
                continue;
            };
            let trash_path = trash_dir.join(name);
            if !trash_path.is_file() {
                failed.push(BatchFailure {
                    name: name.clone(),
                    message: "فایل زباله پیدا نشد".to_string(),
                });
                continue;
            }
            let get_str = |keys: &[&str]| -> Option<String> {
                keys.iter()
                    .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(str::to_string))
            };
            let original_name = get_str(&["original_name", "name"])
                .unwrap_or_else(|| name.clone());
            let orig_stored = get_str(&["stored_name"]).unwrap_or_else(|| name.clone());
            if !is_plain_stored_name(&orig_stored) {
                return Err(format!(
                    "نام ذخیره‌شده‌ی نامعتبر در زباله: {original_name}"
                ));
            }

            let size_bytes = std::fs::metadata(&trash_path)
                .map(|m| m.len() as i64)
                .unwrap_or(0);
            let sha = match hash_file(&trash_path) {
                Ok(s) => s,
                Err(e) => {
                    failed.push(BatchFailure {
                        name: name.clone(),
                        message: err_text(e),
                    });
                    continue;
                }
            };
            let tags: Vec<String> = v
                .get("tags")
                .and_then(|t| t.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| t.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            pending.push(PendingRestore {
                trash_name: name.clone(),
                trash_path,
                sidecar_path,
                original_name,
                orig_stored,
                subject: get_str(&["subject", "subject_name"]),
                chapter: v.get("chapter").and_then(|x| x.as_i64()),
                lesson: v.get("lesson").and_then(|x| x.as_i64()),
                school_year: get_str(&["school_year"]),
                kind: get_str(&["kind"])
                    .and_then(|k| db::resolve_kind(&k).map(str::to_string)),
                note: get_str(&["note"]).unwrap_or_default(),
                imported_at: get_str(&["imported_at"]).unwrap_or_else(now_iso),
                tags,
                size_bytes,
                sha,
            });
        }

        // Phase 2: restore one file at a time, outside any long
        // transaction. The row lands first with an empty stored
        // name (its real id names the file when the original
        // stored name is taken); the move follows, then the
        // stored name and tags. A failure at any step removes
        // the row and puts a moved file back in the trash, so
        // rows and files stay consistent and the rest of the
        // batch continues.
        let mut restored = 0usize;
        let conn_ref: &Connection = conn;
        for item in &pending {

            let step = (|| -> Result<(), String> {
                let subject_id: Option<i64> = match &item.subject {
                    Some(subject) if !subject.trim().is_empty() => {
                        db::get_or_create(conn_ref, "subjects", subject).map_err(err_text)?
                    }
                    _ => None,
                };
                // Explicit id above both the catalog maximum and
                // every numeric prefix on disk, so the generated
                // fallback name cannot land on an orphan file
                // whose prefix reuses a deleted id.
                let id = next_free_file_id(conn_ref, &files_dir)?;
                conn_ref
                    .execute(
                        "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
                         sha256, imported_at, subject_id, chapter, lesson, school_year, kind, \
                         note, available) \
                         VALUES (?1, '', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0)",
                        params![
                            id,
                            item.original_name,
                            match_key(&item.original_name),
                            item.size_bytes,
                            item.sha,
                            item.imported_at,
                            subject_id,
                            item.chapter,
                            item.lesson,
                            item.school_year,
                            item.kind,
                            item.note,
                        ],
                    )
                    .map_err(err_text)?;
                let stored_name = if files_dir.join(&item.orig_stored).exists() {
                    format!(
                        "{id:06}{}",
                        sanitized_import_extension(&item.orig_stored)
                    )
                } else {
                    item.orig_stored.clone()
                };
                let dest = files_dir.join(&stored_name);
                if dest.exists() {
                    // Never overwrite what is at the target; the
                    // trash file has not moved yet, so removing
                    // the placeholder row leaves the entry ready
                    // to retry.
                    let _ =
                        conn_ref.execute("DELETE FROM files WHERE id = ?1", params![id]);
                    return Err("نام ذخیره‌شده‌ی مقصد از قبل وجود دارد".to_string());
                }
                if let Err(e) = std::fs::rename(&item.trash_path, &dest) {
                    let _ =
                        conn_ref.execute("DELETE FROM files WHERE id = ?1", params![id]);
                    return Err(err_text(e));
                }
                let undo = |conn: &Connection| {
                    let _ = std::fs::rename(&dest, &item.trash_path);
                    let _ =
                        conn.execute("DELETE FROM files WHERE id = ?1", params![id]);
                };
                if let Err(e) = conn_ref.execute(
                    "UPDATE files SET stored_name = ?1, available = 1 WHERE id = ?2",
                    params![stored_name, id],
                ) {
                    undo(conn_ref);
                    return Err(err_text(e));
                }
                for tag in &item.tags {
                    let tag_id = match db::get_or_create(conn_ref, "tags", tag) {
                        Ok(Some(tag_id)) => Some(tag_id),
                        Ok(None) => None,
                        Err(e) => {
                            undo(conn_ref);
                            return Err(err_text(e));
                        }
                    };
                    if let Some(tag_id) = tag_id {
                        if let Err(e) = conn_ref.execute(
                            "INSERT OR IGNORE INTO file_tags(file_id, tag_id) \
                             VALUES (?1, ?2)",
                            params![id, tag_id],
                        ) {
                            undo(conn_ref);
                            return Err(err_text(e));
                        }
                    }
                }
                Ok(())
            })();
            match step {
                Ok(()) => {
                    let _ = std::fs::remove_file(&item.sidecar_path);
                    restored += 1;
                }
                Err(e) => {
                    failed.push(BatchFailure {
                        name: item.trash_name.clone(),
                        message: e,
                    });
                }
            }
        }
        // Best-effort: the restores already happened, so a failed
        // log write must not reclassify them as an error.
        let _ = db::log(conn, "restore_from_trash", &format!("{restored} files"));
        Ok(BatchOutcome {
            done: restored,
            failed,
        })
    }

    /// Permanently delete trash entries (file + sidecar). Irreversible —
    /// the UI always confirms before calling this.
    pub fn purge_trash(
        &self,
        conn: &mut Connection,
        trash_names: &[String],
    ) -> Result<BatchOutcome, String> {
        let trash_dir = self.root.join("files").join(".trash");
        let meta_dir = self.root.join("files").join(".trash_meta");
        // Every name is validated before anything is removed:
        // a name that is not one plain component refuses the
        // whole call, so a crafted name can never steer a
        // removal outside the trash folders.
        for name in trash_names {
            if !is_plain_stored_name(name) {
                return Err(format!("نام نامعتبر در زباله: {name}"));
            }
        }
        let mut outcome = BatchOutcome::default();
        let mut seen: HashSet<String> = HashSet::new();
        for name in trash_names {
            if !seen.insert(name.clone()) {
                continue;
            }
            // An entry counts once when either its trash file
            // or its sidecar was removed, so sidecar-less and
            // file-less entries purge (and count) too. A removal
            // that fails for any reason other than "not there"
            // leaves part of the entry behind, so the entry is
            // reported as failed rather than done-and-failed.
            let mut removed = false;
            let mut failure: Option<String> = None;
            let note_removal = |result: std::io::Result<()>,
                                      removed: &mut bool,
                                      failure: &mut Option<String>| {
                match result {
                    Ok(()) => *removed = true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        if failure.is_none() {
                            *failure = Some(err_text(e));
                        }
                    }
                }
            };
            note_removal(
                std::fs::remove_file(trash_dir.join(name)),
                &mut removed,
                &mut failure,
            );
            let sidecar = meta_dir.join(format!("{name}.json"));
            note_removal(
                std::fs::remove_file(&sidecar),
                &mut removed,
                &mut failure,
            );
            match failure {
                Some(message) => outcome.failed.push(BatchFailure {
                    name: name.clone(),
                    message,
                }),
                None if removed => outcome.done += 1,
                None => outcome.failed.push(BatchFailure {
                    name: name.clone(),
                    message: "در زباله پیدا نشد".to_string(),
                }),
            }
        }
        // Best-effort: the deletions already happened, so a
        // failed log write must not reclassify them as an error.
        let _ = db::log(conn, "purge_trash", &format!("{} files", outcome.done));
        Ok(outcome)
    }

    /// Permanently delete everything currently in the trash.
    pub fn empty_trash(&self, conn: &mut Connection) -> Result<BatchOutcome, String> {
        let names: Vec<String> = self
            .list_trash()
            .into_iter()
            .map(|e| e.trash_name)
            .collect();
        self.purge_trash(conn, &names)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

// --- default library path (port of Python paths.py) ------------------------

fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(v) = std::env::var_os("USERPROFILE") {
            if !v.is_empty() {
                return PathBuf::from(v);
            }
        }
    }
    if let Some(v) = std::env::var_os("HOME") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(".")
}

#[cfg(not(windows))]
fn xdg_documents_dir(home: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(home.join(".config").join("user-dirs.dirs")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("XDG_DOCUMENTS_DIR=") {
            let value = rest.trim().trim_matches('"');
            if let Some(stripped) = value.strip_prefix("$HOME") {
                return Some(home.join(stripped.trim_start_matches('/')));
            }
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// Windows Documents folder via the shell Known Folder API, so a
/// folder redirected by OneDrive (or a group policy) is honoured
/// instead of the literal `%USERPROFILE%\Documents`. Falls back to
/// the OneDrive folder when its Documents directory exists, then to
/// the plain profile-relative path.
#[cfg(windows)]
fn windows_documents_dir(home: &Path) -> PathBuf {
    if let Some(path) = known_folder_documents() {
        return path;
    }
    if let Some(one_drive) = std::env::var_os("OneDrive").filter(|v| !v.is_empty()) {
        let documents = PathBuf::from(one_drive).join("Documents");
        if documents.is_dir() {
            return documents;
        }
    }
    home.join("Documents")
}

#[cfg(windows)]
fn known_folder_documents() -> Option<PathBuf> {
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }
    #[link(name = "ole32")]
    extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const Guid,
            flags: u32,
            token: *mut std::ffi::c_void,
            path: *mut *mut u16,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut std::ffi::c_void);
    }
    // FOLDERID_Documents {F29F85E0-4FF9-1068-AB91-08002B27B83D}
    const FOLDERID_DOCUMENTS: Guid = Guid {
        data1: 0xF29F_85E0,
        data2: 0x4FF9,
        data3: 0x1068,
        data4: [0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB8, 0x3D],
    };
    let mut ptr: *mut u16 = std::ptr::null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_DOCUMENTS,
            0,
            std::ptr::null_mut(),
            &mut ptr,
        )
    };
    if hr != 0 || ptr.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut index = 0usize;
    while unsafe { *ptr.add(index) } != 0 {
        units.push(unsafe { *ptr.add(index) });
        index += 1;
    }
    unsafe { CoTaskMemFree(ptr.cast()) };
    let text = String::from_utf16_lossy(&units);
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

pub fn default_library_path() -> PathBuf {
    let home = home_dir();
    #[cfg(windows)]
    {
        windows_documents_dir(&home).join("DarsPackTauriLibrary")
    }
    #[cfg(not(windows))]
    {
        if let Some(docs) = xdg_documents_dir(&home) {
            return docs.join("DarsPackTauriLibrary");
        }
        let documents = home.join("Documents");
        if documents.is_dir() {
            return documents.join("DarsPackTauriLibrary");
        }
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"));
        data_home.join("DarsPackTauriLibrary")
    }
}

// --- changing the library location -----------------------------------------
//
// Two operations share one rule set: the configured library folder is
// only ever switched to a folder that has been checked first, and a
// failed check leaves settings (and the old library) untouched.
//
// - `relocate_to` copies the current library into a NEW empty folder:
//   catalogued files are copied and hash-verified, the trash folders
//   and the feedback files at the library root travel with it, and the
//   catalog arrives through a WAL-safe `VACUUM INTO` snapshot (the
//   same pattern the full backup uses). The destination is verified
//   end to end — reopened, row-for-row compared, every file hashed
//   again — before it is handed back for the settings switch. The old
//   folder is never modified or deleted.
// - `validate_switch_target` checks a folder to OPEN as the library
//   without copying anything: an existing library (a readable catalog
//   with the expected tables) or an empty folder that becomes a new
//   library on first open. Anything else is refused, so pointing the
//   app at an unrelated folder cannot pollute it with a catalog.

/// Root-level files an app run can leave next to `catalog.db`. They
/// travel with a relocation; `catalog.db-wal`/`-shm` never do (the
/// snapshot supersedes them) and neither does a `settings.json`
/// copied from elsewhere (settings live in the config folder now; a
/// stale one could point back at the old library).
const RELOCATED_ROOT_FILES: [&str; 3] = [
    "feedback.jsonl",
    "feedback_pending.json",
    "feedback_draft.json",
];

/// Make a path absolute against the current folder and collapse `.`
/// and `..` segments lexically, without touching the filesystem or
/// rewriting the spelling the way canonicalization would. Relative
/// library paths stored by older flows resolve the same way on every
/// read within a process.
pub(crate) fn absolute_lexical(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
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

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

/// Absolute form for COMPARISONS only: the longest existing ancestor
/// is canonicalized (resolving symlinks and junctions) and the
/// missing tail appended, so two spellings of one folder — different
/// case, trailing separators, `.` segments, a link — compare equal.
fn normalized_absolute(path: &Path) -> PathBuf {
    let absolute = absolute_lexical(path);
    let mut ancestor = absolute.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !ancestor.as_os_str().is_empty() && !ancestor.exists() {
        match ancestor.file_name() {
            Some(name) => tail.push(name.to_os_string()),
            None => break,
        }
        if !ancestor.pop() {
            break;
        }
    }
    let mut base = match std::fs::canonicalize(&ancestor) {
        Ok(p) => strip_verbatim_prefix(p),
        Err(_) => ancestor,
    };
    for name in tail.iter().rev() {
        base.push(name);
    }
    base
}

fn component_key(path: &Path) -> Vec<String> {
    path.components()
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

fn paths_equal(a: &Path, b: &Path) -> bool {
    component_key(a) == component_key(b)
}

/// True when `child` sits strictly below `parent` (component-wise, so
/// `/data/lib` is not inside `/data/lib2`).
fn is_within(child: &Path, parent: &Path) -> bool {
    let child_key = component_key(child);
    let parent_key = component_key(parent);
    child_key.len() > parent_key.len() && child_key[..parent_key.len()] == parent_key[..]
}

/// Refuse the two relations that would corrupt a location change:
/// the same folder twice, and either folder nested inside the other
/// (a destination inside the current library would mix two libraries
/// in one tree; the same goes the other way round).
fn check_location_relation(current: &Path, target: &Path) -> Result<(), String> {
    let current_norm = normalized_absolute(current);
    let target_norm = normalized_absolute(target);
    if paths_equal(&current_norm, &target_norm) {
        return Err("همان پوشه انتخاب شد".to_string());
    }
    if is_within(&target_norm, &current_norm) || is_within(&current_norm, &target_norm) {
        return Err(
            "پوشه‌ی مقصد داخل کتابخانه‌ی کنونی است یا کتابخانه‌ی کنونی داخل آن؛ \
             یک پوشه‌ی جدا انتخاب کن."
                .to_string(),
        );
    }
    Ok(())
}

/// A stored name must be one plain file name: no separators, no
/// drive or colon parts, no parent references, no trailing dot
/// or space trimming tricks, on every platform. Rows come from
/// a catalog file that can be copied around by hand, so a name
/// like `../x` must never be able to steer a file operation
/// outside its folder. Shared with sibling modules in the crate.
pub(crate) fn is_plain_stored_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('\0')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains(':')
        && name.trim_end_matches(['.', ' ']) == name
        && Path::new(name).components().count() == 1
}

/// Copy every regular file below `src_dir` into `dest_dir`,
/// preserving the relative layout. Directory symlinks are not
/// followed (a link cycle in a trash folder must not loop forever);
/// a symlink to a file is copied as its content.
fn copy_tree_files(src_dir: &Path, dest_dir: &Path) -> Result<usize, String> {
    fn walk(src: &Path, dst: &Path, count: &mut usize) -> Result<(), String> {
        std::fs::create_dir_all(dst).map_err(err_text)?;
        let read = std::fs::read_dir(src).map_err(err_text)?;
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in &entries {
            let path = entry.path();
            let target = dst.join(entry.file_name());
            let file_type = entry.file_type().map_err(err_text)?;
            if file_type.is_dir() {
                walk(&path, &target, count)?;
            } else if file_type.is_file()
                || (file_type.is_symlink() && path.is_file())
            {
                std::fs::copy(&path, &target).map_err(err_text)?;
                *count += 1;
            }
        }
        Ok(())
    }
    let mut count = 0usize;
    walk(src_dir, dest_dir, &mut count)?;
    Ok(count)
}

fn snapshot_file_name() -> String {
    format!(".catalog-snapshot-{}.db", std::process::id())
}

/// Undo a failed relocation at the destination. The destination was
/// verified empty (or absent) before anything was written, so every
/// entry in it is ours: remove them all and, when the folder already
/// existed, leave it empty again.
fn cleanup_partial_dest(dest_root: &Path, dest_existed: bool) {
    if !dest_existed {
        let _ = std::fs::remove_dir_all(dest_root);
        return;
    }
    let _ = std::fs::remove_dir_all(dest_root.join("files"));
    let snapshot = snapshot_file_name();
    let mut root_files: Vec<String> = vec![
        "catalog.db".to_string(),
        snapshot.clone(),
        format!("{snapshot}-wal"),
        format!("{snapshot}-shm"),
    ];
    root_files.extend(RELOCATED_ROOT_FILES.iter().map(|n| n.to_string()));
    for name in &root_files {
        let _ = std::fs::remove_file(dest_root.join(name));
    }
}

/// Copy the whole library at `src` into `dest` (a folder that does
/// not exist yet, or an empty one) and verify the copy. Returns the
/// destination root on success; the caller switches the configured
/// library only then. On any failure the partial destination is
/// removed and the source library is left exactly as it was.
/// Catalogued files missing on disk travel as unavailable rows
/// (counted in the destination activity log) instead of
/// blocking the move.
pub fn relocate_to(src: &Library, dest: &Path) -> Result<PathBuf, String> {
    if dest.as_os_str().is_empty() {
        return Err("پوشه‌ی مقصد خالی است".to_string());
    }
    let src_root = src.root().to_path_buf();
    let dest_root = absolute_lexical(dest);
    check_location_relation(&src_root, &dest_root)?;

    let dest_existed = match std::fs::metadata(&dest_root) {
        Ok(meta) if meta.is_dir() => true,
        Ok(_) => return Err("مسیر مقصد پوشه نیست".to_string()),
        Err(_) => false,
    };
    if dest_existed {
        let mut read =
            std::fs::read_dir(&dest_root).map_err(err_text)?;
        if read.next().is_some() {
            return Err(
                "پوشه‌ی مقصد خالی نیست؛ برای جابه‌جایی یک پوشه‌ی خالی یا تازه \
                 انتخاب کن. برای باز کردن یک کتابخانه‌ی موجود، آن را باز کن."
                    .to_string(),
            );
        }
    }

    let src_files = src_root.join("files");
    let dest_files = dest_root.join("files");
    if let Err(e) = std::fs::create_dir_all(&dest_files) {
        cleanup_partial_dest(&dest_root, dest_existed);
        return Err(err_text(e));
    }

    // Consistent catalog snapshot first (VACUUM INTO is the WAL-safe
    // copy); the copy below is driven by the snapshot's rows, so a
    // file imported into the source mid-copy cannot sneak in half.
    let snapshot_path = dest_root.join(snapshot_file_name());
    let snapshot_tmp = snapshot_path.to_string_lossy().into_owned();
    let escaped = snapshot_tmp.replace('\'', "''");
    let copy_result = (|| -> Result<Vec<(String, String, String)>, String> {
        let conn = src.connect()?;
        // The snapshot carries the source availability flags, so
        // refresh them explicitly here: the copy below hashes every
        // file anyway, and a stale flag would otherwise travel
        // into the destination catalog.
        src.reconcile_available(&conn)?;
        conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))
            .map_err(err_text)?;
        drop(conn);
        let rows: Vec<(String, String, String)> = {
            let snap_conn = db::connect(&snapshot_path).map_err(err_text)?;
            let mut stmt = snap_conn
                .prepare(
                    "SELECT stored_name, sha256, original_name FROM files ORDER BY id",
                )
                .map_err(err_text)?;
            let collected = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(err_text)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(err_text)?;
            collected
        };
        Ok(rows)
    })();
    let rows = match copy_result {
        Ok(rows) => rows,
        Err(e) => {
            cleanup_partial_dest(&dest_root, dest_existed);
            return Err(e);
        }
    };
    // The snapshot connection is closed; drop any sidecar files it
    // left so the rename below moves one self-contained catalog.
    let _ = std::fs::remove_file(format!("{snapshot_tmp}-wal"));
    let _ = std::fs::remove_file(format!("{snapshot_tmp}-shm"));

    // Preflight: every catalogued name must be one plain stored
    // name BEFORE anything is copied, so a broken source fails
    // fast instead of halfway through a long copy. A file that
    // is simply gone from disk does not block the move: it is
    // collected here, skipped during the copy, marked
    // unavailable in the destination catalog, and counted in
    // the relocation log line.
    let mut missing_stored: HashSet<String> = HashSet::new();
    for (stored_name, _sha, original_name) in &rows {
        if !is_plain_stored_name(stored_name) {
            cleanup_partial_dest(&dest_root, dest_existed);
            return Err(format!(
                "نام ذخیره‌شده‌ی نامعتبر در کاتالوگ: {original_name}"
            ));
        }
        if !src_files.join(stored_name).is_file() {
            missing_stored.insert(stored_name.clone());
        }
    }

    // Copy each present file and verify its hash at the destination.
    for (stored_name, expected_sha, _original) in &rows {
        if missing_stored.contains(stored_name) {
            continue;
        }
        let src_path = src_files.join(stored_name);
        let dst_path = dest_files.join(stored_name);
        if let Err(e) = std::fs::copy(&src_path, &dst_path) {
            cleanup_partial_dest(&dest_root, dest_existed);
            return Err(err_text(e));
        }
        match hash_file(&dst_path) {
            Ok(actual) if actual == *expected_sha => {}
            Ok(_) => {
                cleanup_partial_dest(&dest_root, dest_existed);
                return Err(format!("بررسی ناموفق بود: {stored_name}"));
            }
            Err(e) => {
                cleanup_partial_dest(&dest_root, dest_existed);
                return Err(e);
            }
        }
    }

    // The trash folders travel too, or deleted files would silently
    // vanish from the new library's trash.
    for sub in [".trash", ".trash_meta"] {
        let src_sub = src_files.join(sub);
        if src_sub.is_dir() {
            if let Err(e) = copy_tree_files(&src_sub, &dest_files.join(sub)) {
                cleanup_partial_dest(&dest_root, dest_existed);
                return Err(e);
            }
        }
    }

    // Feedback files at the library root travel as well.
    let mut feedback_sizes: Vec<(&str, u64)> = Vec::new();
    for name in RELOCATED_ROOT_FILES {
        let src_path = src_root.join(name);
        if src_path.is_file() {
            let size = match std::fs::metadata(&src_path) {
                Ok(m) => m.len(),
                Err(e) => {
                    cleanup_partial_dest(&dest_root, dest_existed);
                    return Err(err_text(e));
                }
            };
            if let Err(e) = std::fs::copy(&src_path, dest_root.join(name)) {
                cleanup_partial_dest(&dest_root, dest_existed);
                return Err(err_text(e));
            }
            feedback_sizes.push((name, size));
        }
    }

    // The catalog lands last, under its real name, only now that
    // every file it references is verified in place.
    if let Err(e) = std::fs::rename(&snapshot_path, dest_root.join("catalog.db")) {
        cleanup_partial_dest(&dest_root, dest_existed);
        return Err(err_text(e));
    }

    // Verify the destination as an independent library: reopen it,
    // compare its rows with the snapshot's, hash every file again,
    // and count the trash entries on both sides.
    let source_trash_count = src.list_trash().len();
    let verify_result = (|| -> Result<(), String> {
        let dest_lib = Library::new(dest_root.clone());
        let dest_conn = dest_lib.connect()?;
        if dest_lib.summary(&dest_conn)?.total != rows.len() as i64 {
            return Err("بررسی کاتالوگ مقصد ناموفق بود".to_string());
        }
        let dest_rows: Vec<(String, String)> = {
            let mut stmt = dest_conn
                .prepare("SELECT stored_name, sha256 FROM files ORDER BY id")
                .map_err(err_text)?;
            let collected = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(err_text)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(err_text)?;
            collected
        };
        let expected: Vec<(String, String)> = rows
            .iter()
            .map(|(stored, sha, _)| (stored.clone(), sha.clone()))
            .collect();
        if dest_rows != expected {
            return Err("بررسی کاتالوگ مقصد ناموفق بود".to_string());
        }
        for (stored_name, expected_sha) in &dest_rows {
            if missing_stored.contains(stored_name) {
                continue;
            }
            let actual = hash_file(&dest_files.join(stored_name))?;
            if actual != *expected_sha {
                return Err(format!("بررسی ناموفق بود: {stored_name}"));
            }
        }
        for stored_name in &missing_stored {
            dest_conn
                .execute(
                    "UPDATE files SET available = 0 WHERE stored_name = ?1",
                    params![stored_name],
                )
                .map_err(err_text)?;
        }
        if dest_lib.list_trash().len() != source_trash_count {
            return Err("بررسی زباله‌ی مقصد ناموفق بود".to_string());
        }
        for (name, size) in &feedback_sizes {
            let copied = std::fs::metadata(dest_root.join(name)).map_err(err_text)?;
            if copied.len() != *size {
                return Err("بررسی فایل‌های مقصد ناموفق بود".to_string());
            }
        }
        let detail = if missing_stored.is_empty() {
            format!("{} files", rows.len())
        } else {
            format!(
                "{} files, {} missing",
                rows.len(),
                missing_stored.len()
            )
        };
        let _ = db::log(&dest_conn, "relocate", &detail);
        Ok(())
    })();
    if let Err(e) = verify_result {
        cleanup_partial_dest(&dest_root, dest_existed);
        return Err(e);
    }

    Ok(dest_root)
}

/// Check a folder to OPEN as the library (no copying): it must be an
/// existing folder holding a readable library catalog, or a folder
/// with nothing in it (which becomes a new library on first open).
/// Returns the absolute folder to store in settings.
pub fn validate_switch_target(current: &Path, target: &Path) -> Result<PathBuf, String> {
    if target.as_os_str().is_empty() {
        return Err("پوشه‌ی کتابخانه خالی است".to_string());
    }
    let target_root = absolute_lexical(target);
    let meta = std::fs::metadata(&target_root)
        .map_err(|_| format!("این پوشه وجود ندارد: {}", target_root.display()))?;
    if !meta.is_dir() {
        return Err("این مسیر پوشه نیست".to_string());
    }
    check_location_relation(current, &target_root)?;

    let catalog = target_root.join("catalog.db");
    if catalog.is_file() {
        // Read-only-shape check: open the existing file without
        // creating tables or changing its journal mode, and refuse
        // anything that is not a catalog with the expected tables.
        let conn = db::open_existing(&catalog).map_err(|e| {
            format!("این پوشه کتابخانه‌ی خوانایی نیست: {e}")
        })?;
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(|e| format!("این پوشه کتابخانه‌ی خوانایی نیست: {e}"))?;
        if integrity != "ok" {
            return Err("کاتالوگ این پوشه خراب است و باز نمی‌شود".to_string());
        }
        let mut stmt = conn
            .prepare("PRAGMA table_info(files)")
            .map_err(|e| format!("این پوشه کتابخانه‌ی خوانایی نیست: {e}"))?;
        let columns = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| format!("این پوشه کتابخانه‌ی خوانایی نیست: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("این پوشه کتابخانه‌ی خوانایی نیست: {e}"))?;
        drop(stmt);
        drop(conn);
        for required in ["stored_name", "original_name", "sha256"] {
            if !columns.iter().any(|c| c == required) {
                return Err(
                    "این پوشه کتابخانه نیست؛ catalog.db آن از شکل دیگری است"
                        .to_string(),
                );
            }
        }
        return Ok(target_root);
    }

    // No catalog: only a completely empty folder may become a new
    // library. A folder with other content stays untouched.
    let mut read = std::fs::read_dir(&target_root).map_err(err_text)?;
    if read.next().is_some() {
        return Err(
            "این پوشه کتابخانه نیست؛ یک پوشه‌ی دارای catalog.db یا یک پوشه‌ی خالی انتخاب کن"
                .to_string(),
        );
    }
    Ok(target_root)
}

// --- sample library contents (synthetic study text, fixed fixtures) --------

struct SampleSpec {
    original_name: &'static str,
    subject: Option<&'static str>,
    chapter: Option<i64>,
    lesson: Option<i64>,
    kind: &'static str,
    school_year: &'static str,
    note: &'static str,
    tags: &'static [&'static str],
    content: &'static str,
    imported_at: &'static str,
}

const WORKSHEET_CONTENT: &str = "کاربرگ علوم تجربی — درس ۴\n\n۱. بخش‌های اصلی یاخته را نام ببرید.\n۲. کار گیاه چیست؟\n۳. تفاوت یاخته‌ی گیاهی و جانوری را بنویسید.\n";

const SAMPLE: &[SampleSpec] = &[
    SampleSpec {
        original_name: "جزوه ریاضی فصل ۲.txt",
        subject: Some("ریاضی"),
        chapter: Some(2),
        lesson: Some(3),
        kind: "جزوه",
        school_year: "1404-1405",
        note: "فصل ۲ و ۳ مهم است؛ تمرین‌های آخر فصل حل شود.",
        tags: &["مهم", "امتحان"],
        content: "جزوه‌ی ریاضی — فصل ۲، درس ۳\n\nمعادله‌های خطی: به متغیرهایی گفته می‌شود که توان آن‌ها یک است.\nتمرین: ۲x + ۵ = ۱۳ را حل کنید.\n",
        imported_at: "2026-09-23T08:30:00",
    },
    SampleSpec {
        original_name: "نمونه\u{200C}سوال ریاضی فصل ۲.txt",
        subject: Some("ریاضی"),
        chapter: Some(2),
        lesson: None,
        kind: "نمونه\u{200C}سوال",
        school_year: "1404-1405",
        note: "",
        tags: &[],
        content: "نمونه‌سوال ریاضی فصل ۲ — نسخه‌ی اول\n\n۱) معادله‌ی ۳x − ۴ = ۱۱ را حل کنید.\n۲) اگر x = ۵ باشد، مقدار ۲x² − ۳x را بیابید.\n",
        imported_at: "2026-09-24T09:00:00",
    },
    SampleSpec {
        original_name: "نمونه\u{200C}سوال ریاضی فصل ۲.txt",
        subject: Some("ریاضی"),
        chapter: Some(2),
        lesson: None,
        kind: "نمونه\u{200C}سوال",
        school_year: "1404-1405",
        note: "نسخه‌ی دوم — سوال‌های سخت‌تر.",
        tags: &["سخت"],
        content: "نمونه‌سوال ریاضی فصل ۲ — نسخه‌ی دوم\n\n۱) دستگاه دو معادله و دو مجهول را حل کنید.\n۲) نشان دهید حاصل‌ضرب دو عدد طبیعی متوالی همواره زوج است.\n",
        imported_at: "2026-09-25T09:00:00",
    },
    SampleSpec {
        original_name: "کاربرگ علوم تجربی درس ۴.txt",
        subject: Some("علوم تجربی"),
        chapter: None,
        lesson: Some(4),
        kind: "کاربرگ",
        school_year: "1404-1405",
        note: "",
        tags: &[],
        content: WORKSHEET_CONTENT,
        imported_at: "2026-09-26T09:00:00",
    },
    SampleSpec {
        original_name: "کاربرگ علوم.txt",
        subject: Some("علوم تجربی"),
        chapter: None,
        lesson: None,
        kind: "کاربرگ",
        school_year: "1404-1405",
        note: "همان کاربرگ درس ۴ با نام دیگر؟",
        tags: &[],
        content: WORKSHEET_CONTENT,
        imported_at: "2026-09-26T09:05:00",
    },
    SampleSpec {
        original_name: "جزوه ادبیات فارسی درس ۱.txt",
        subject: Some("ادبیات فارسی"),
        chapter: None,
        lesson: Some(1),
        kind: "جزوه",
        school_year: "1405-1406",
        note: "",
        tags: &["خوانده‌شده"],
        content: "جزوه‌ی ادبیات فارسی — درس ۱\n\nستایش: به نام خداوند جان و خرد.\nمعنی واژه‌ها و آرایه‌های درس را مرور کنید.\n",
        imported_at: "2026-10-02T10:15:00",
    },
    SampleSpec {
        original_name: "نمونه\u{200C}سوال زبان انگلیسی.txt",
        subject: Some("زبان انگلیسی"),
        chapter: None,
        lesson: None,
        kind: "نمونه\u{200C}سوال",
        school_year: "1405-1406",
        note: "گرامر units 1–3.",
        tags: &[],
        content: "English sample questions — Units 1–3\n\n1) Choose the correct answer: She ___ (go/goes) to school every day.\n2) Write the plural of: child, foot, tooth.\n",
        imported_at: "2026-10-09T18:45:00",
    },
    SampleSpec {
        original_name: "فایل بدون عنوان.txt",
        subject: None,
        chapter: None,
        lesson: None,
        kind: "سایر",
        school_year: "1405-1406",
        note: "",
        tags: &[],
        content: "یادداشت آزاد\n\nاین فایل هنوز درسی ندارد؛ از جزئیات فایل می‌توان برایش درس ثبت کرد.\n",
        imported_at: "2026-10-20T12:00:00",
    },
    SampleSpec {
        original_name: "خلاصه علوم تجربی فصل ۵.txt",
        subject: Some("علوم تجربی"),
        chapter: Some(5),
        lesson: None,
        kind: "جزوه",
        school_year: "1405-1406",
        note: "قبل از امتحان حتماً مرور شود.",
        tags: &["جمع‌بندی", "امتحان"],
        content: "خلاصه‌ی علوم تجربی — فصل ۵\n\nنکته‌های کلیدی فصل و شکل‌های مهم کتاب.\nجمع‌بندی شب امتحان: تعریف‌ها را یک بار بلند بخوانید.\n",
        imported_at: "2026-11-01T07:30:00",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_seed_creates_flagged_library() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-seedtest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();

        let seeded = lib.seed_sample(&mut conn).unwrap();
        assert_eq!(seeded, SAMPLE.len());

        let summary = lib.summary(&conn).unwrap();
        assert_eq!(summary.total, SAMPLE.len() as i64);
        assert_eq!(summary.unclassified, 1);
        assert!(summary.dup_wasted_bytes > 0);

        let files = lib.list_files(&conn).unwrap();
        assert_eq!(files.len(), SAMPLE.len());
        // stored files exist on disk with the id-based names
        for f in &files {
            assert!(dir.join("files").join(&f.stored_name).is_file(), "{}", f.stored_name);
        }
        // the duplicate pair and the conflict pair are both flagged
        assert!(files.iter().any(|f| !f.issue.duplicate_ids.is_empty()));
        assert!(files.iter().any(|f| !f.issue.conflict_ids.is_empty()));

        // re-seeding a non-empty library is refused
        assert!(lib.seed_sample(&mut conn).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_meta_replaces_fields_and_tags() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-updatetest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let before = lib.list_files(&conn).unwrap();
        let target = before.iter().find(|f| f.subject_id.is_none()).unwrap().clone();

        let updated = lib
            .update_meta(
                &mut conn,
                &UpdateMeta {
                    file_id: target.id,
                    subject_name: "مطالعات اجتماعی".to_string(),
                    chapter: Some(1),
                    lesson: None,
                    kind: Some("جزوه".to_string()),
                    school_year: Some("1405-1406".to_string()),
                    note: "حالا دسته‌بندی شد".to_string(),
                    tags: vec!["تازه".to_string()],
                },
            )
            .unwrap();
        assert_eq!(updated.subject_name.as_deref(), Some("مطالعات اجتماعی"));
        assert_eq!(updated.chapter, Some(1));
        assert_eq!(updated.tags, vec!["تازه".to_string()]);
        assert_eq!(lib.summary(&conn).unwrap().unclassified, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_by_id_matches_list_row_without_touching_other_flags() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-filebyid-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let listed = lib.list_files(&conn).unwrap();

        // Listed tags stay in name order.
        for row in &listed {
            let mut sorted = row.tags.clone();
            sorted.sort();
            assert_eq!(row.tags, sorted, "tags of {}", row.original_name);
        }

        // Every listed row comes back identical through the
        // single-row lookup, issue flags included.
        for expected in &listed {
            let got = lib
                .file_by_id(&conn, expected.id)
                .unwrap()
                .expect("listed row must be found by id");
            assert_eq!(got.original_name, expected.original_name);
            assert_eq!(got.stored_name, expected.stored_name);
            assert_eq!(got.sha256, expected.sha256);
            assert_eq!(got.subject_id, expected.subject_id);
            assert_eq!(got.subject_name, expected.subject_name);
            assert_eq!(got.chapter, expected.chapter);
            assert_eq!(got.lesson, expected.lesson);
            assert_eq!(got.kind, expected.kind);
            assert_eq!(got.school_year, expected.school_year);
            assert_eq!(got.note, expected.note);
            assert_eq!(got.tags, expected.tags);
            assert_eq!(got.available, expected.available);
            assert_eq!(got.issue.duplicate_ids, expected.issue.duplicate_ids);
            assert_eq!(got.issue.conflict_ids, expected.issue.conflict_ids);
            assert_eq!(
                got.issue.same_content_different_name,
                expected.issue.same_content_different_name
            );
        }
        assert!(lib.file_by_id(&conn, 999_999).unwrap().is_none());

        // Two files vanish externally. Looking up one refreshes
        // only that row's flag; the other's stored flag is stale
        // until a listing runs.
        let victim = listed[0].clone();
        let other = listed[1].clone();
        std::fs::remove_file(dir.join("files").join(&victim.stored_name)).unwrap();
        std::fs::remove_file(dir.join("files").join(&other.stored_name)).unwrap();
        let got = lib.file_by_id(&conn, victim.id).unwrap().unwrap();
        assert!(!got.available);
        let victim_flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![victim.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(victim_flag, 0);
        let other_flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![other.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(other_flag, 1, "single-row lookup leaves other flags alone");
        let rows = lib.list_files(&conn).unwrap();
        assert!(
            !rows.iter().find(|f| f.id == other.id).unwrap().available,
            "listing refreshes the other row"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_meta_returns_row_without_restatting_the_library() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-updateone-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let before = lib.list_files(&conn).unwrap();
        let target = before
            .iter()
            .find(|f| f.subject_id.is_none())
            .unwrap()
            .clone();
        let other = before
            .iter()
            .find(|f| f.id != target.id)
            .unwrap()
            .clone();
        // The other file vanishes externally, so its stored flag
        // is stale by the time the metadata save runs.
        std::fs::remove_file(dir.join("files").join(&other.stored_name)).unwrap();

        let updated = lib
            .update_meta(
                &mut conn,
                &UpdateMeta {
                    file_id: target.id,
                    subject_name: "مطالعات اجتماعی".to_string(),
                    chapter: Some(1),
                    lesson: None,
                    kind: Some("جزوه".to_string()),
                    school_year: Some("1405-1406".to_string()),
                    note: "حالا دسته‌بندی شد".to_string(),
                    tags: vec!["مهم".to_string(), "تازه".to_string()],
                },
            )
            .unwrap();
        assert_eq!(updated.subject_name.as_deref(), Some("مطالعات اجتماعی"));
        assert_eq!(updated.chapter, Some(1));
        assert_eq!(updated.tags, vec!["تازه".to_string(), "مهم".to_string()]);
        assert!(updated.available);

        // The save read back only the edited row: the other
        // row's stale flag is still in the catalog.
        let other_flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![other.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(other_flag, 1, "metadata save leaves other flags alone");

        // The returned row matches what a listing reports for
        // the same file, issue flags included.
        let listed = lib.list_files(&conn).unwrap();
        let listed_target = listed.iter().find(|f| f.id == target.id).unwrap();
        assert_eq!(updated.tags, listed_target.tags);
        assert_eq!(updated.available, listed_target.available);
        assert_eq!(
            updated.issue.duplicate_ids,
            listed_target.issue.duplicate_ids
        );
        assert_eq!(
            updated.issue.conflict_ids,
            listed_target.issue.conflict_ids
        );
        assert_eq!(
            updated.issue.same_content_different_name,
            listed_target.issue.same_content_different_name
        );
        assert!(
            !listed.iter().find(|f| f.id == other.id).unwrap().available,
            "listing refreshes the other row"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_copies_hashes_and_skips_duplicates() {
        let base = std::env::temp_dir().join(format!(
            "darspack-importtest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("جزوه ریاضی فصل ۲.txt"), "محتوای ریاضی\n").unwrap();
        std::fs::write(src_dir.join("نسخه‌ی دیگر.txt"), "محتوای ریاضی\n").unwrap();
        std::fs::write(src_dir.join("نمونه سوال علوم فصل سه.txt"), "سوالات علوم\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let paths = vec![src_dir.to_string_lossy().into_owned()];
        let report = lib
            .import_paths(&mut conn, &paths, Some("1405-1406".to_string()), false, false)
            .unwrap();

        // two distinct contents imported, the exact copy skipped
        assert_eq!(report.imported.len(), 2);
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].name, "نسخه‌ی دیگر.txt");
        assert!(report.failed.is_empty());

        let summary = lib.summary(&conn).unwrap();
        assert_eq!(summary.total, 2);
        // classification-first: nothing got a subject at import time
        assert_eq!(summary.unclassified, 2);

        let files = lib.list_files(&conn).unwrap();
        let math = files
            .iter()
            .find(|f| f.original_name.contains("ریاضی"))
            .unwrap();
        assert_eq!(math.chapter, Some(2));
        assert_eq!(math.kind.as_deref(), Some("جزوه"));
        assert_eq!(math.school_year.as_deref(), Some("1405-1406"));
        assert!(base.join("library/files").join(&math.stored_name).is_file());

        let science = report
            .imported
            .iter()
            .find(|s| s.file_id != math.id)
            .unwrap();
        assert_eq!(science.subject.as_deref(), Some("علوم تجربی"));
        assert_eq!(science.chapter, Some(3));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_with_detection_uses_text_evidence() {
        let base = std::env::temp_dir().join(format!(
            "darspack-detectimport-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(
            src_dir.join("سند.txt"),
            "علوم تجربی فصل ۳؛ مقدمه‌ای درباره‌ی علوم تجربی و زندگی گیاهان. علوم تجربی فصل ۳ را با آزمایش یاد می‌گیریم.",
        )
        .unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[src_dir.join("سند.txt").to_string_lossy().into_owned()],
                None,
                true,
                false,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        let sug = &report.imported[0];
        assert_eq!(sug.subject.as_deref(), Some("علوم تجربی"));
        assert_eq!(sug.source.as_deref(), Some("content"));
        assert_eq!(sug.subject_confidence.as_deref(), Some("high"));
        assert_eq!(sug.chapter, Some(3));

        // Stored: chapter from content, subject still NULL (review-only),
        // and the school year stamped by the Rust Jalali conversion.
        let (chapter, subject_id, school_year): (Option<i64>, Option<i64>, Option<String>) =
            conn.query_row(
                "SELECT chapter, subject_id, school_year FROM files WHERE id = ?1",
                rusqlite::params![sug.file_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(chapter, Some(3));
        assert_eq!(subject_id, None);
        assert_eq!(
            school_year.as_deref(),
            Some(crate::core::schoolyear::current_school_year().as_str())
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn trash_round_trip_delete_restore_purge() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-trashtest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files = lib.list_files(&conn).unwrap();
        let victim = files.first().unwrap().clone();

        let moved = lib.delete_files(&mut conn, &[victim.id]).unwrap();
        assert_eq!(moved.done, 1);
        assert!(moved.failed.is_empty());
        assert_eq!(lib.summary(&conn).unwrap().total, (files.len() - 1) as i64);

        let trash = lib.list_trash();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].original_name, victim.original_name);
        let trash_name = trash[0].trash_name.clone();
        assert!(dir.join("files/.trash").join(&trash_name).is_file());

        let restored = lib.restore_trash(&mut conn, &[trash_name.clone()]).unwrap();
        assert_eq!(restored.done, 1);
        assert!(restored.failed.is_empty());
        assert!(lib.list_trash().is_empty());
        let after = lib.list_files(&conn).unwrap();
        assert_eq!(after.len(), files.len());
        assert!(after.iter().any(|f| f.original_name == victim.original_name));

        // delete again and purge forever
        let restored_file = after
            .iter()
            .find(|f| f.original_name == victim.original_name)
            .unwrap()
            .clone();
        lib.delete_files(&mut conn, &[restored_file.id]).unwrap();
        let trash2 = lib.list_trash();
        assert_eq!(trash2.len(), 1);
        let purged = lib.purge_trash(&mut conn, &[trash2[0].trash_name.clone()]).unwrap();
        assert_eq!(purged.done, 1);
        assert!(purged.failed.is_empty());
        assert!(lib.list_trash().is_empty());
        assert!(!dir.join("files/.trash").join(&trash2[0].trash_name).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relocate_copies_verified_library_with_trash() {
        let base = std::env::temp_dir().join(format!(
            "darspack-relocatetest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src = Library::new(base.join("library"));
        let mut conn = src.connect().unwrap();
        src.seed_sample(&mut conn).unwrap();
        // One file waits in the trash; it must travel with the move.
        let victim = src.list_files(&conn).unwrap().remove(0);
        src.delete_files(&mut conn, &[victim.id]).unwrap();
        // A feedback file at the root travels too.
        std::fs::write(src.root().join("feedback.jsonl"), "{\"x\":1}\n").unwrap();
        let source_total = src.summary(&conn).unwrap().total;
        let source_trash = src.list_trash().len();
        drop(conn);

        let dest = base.join("elsewhere").join("moved-library");
        let landed = relocate_to(&src, &dest).unwrap();
        assert!(landed.ends_with("moved-library"));

        let dest_lib = Library::new(dest.clone());
        let dest_conn = dest_lib.connect().unwrap();
        assert_eq!(dest_lib.summary(&dest_conn).unwrap().total, source_total);
        assert_eq!(dest_lib.list_trash().len(), source_trash);
        for f in dest_lib.list_files(&dest_conn).unwrap() {
            let copied = dest.join("files").join(&f.stored_name);
            assert!(copied.is_file(), "{}", f.stored_name);
            assert_eq!(hash_file(&copied).unwrap(), f.sha256);
        }
        assert_eq!(
            std::fs::read_to_string(dest.join("feedback.jsonl")).unwrap(),
            "{\"x\":1}\n"
        );
        // The source library is untouched and still opens.
        let src_conn = src.connect().unwrap();
        assert_eq!(src.summary(&src_conn).unwrap().total, source_total);
        assert_eq!(src.list_trash().len(), source_trash);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn relocate_refuses_unsafe_destinations() {
        let base = std::env::temp_dir().join(format!(
            "darspack-relocatesafe-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src = Library::new(base.join("library"));
        let conn = src.connect().unwrap();
        drop(conn);

        // Same folder, spelled differently.
        let same = base.join("library").join(".");
        assert!(relocate_to(&src, &same).is_err());
        // Destination inside the source library.
        assert!(relocate_to(&src, &base.join("library/nested")).is_err());
        // Source inside the destination.
        assert!(relocate_to(&src, &base).is_err());
        // A non-empty folder must never be overwritten.
        let occupied = base.join("occupied");
        std::fs::create_dir_all(&occupied).unwrap();
        std::fs::write(occupied.join("keep.txt"), "keep").unwrap();
        assert!(relocate_to(&src, &occupied).is_err());
        assert_eq!(
            std::fs::read_to_string(occupied.join("keep.txt")).unwrap(),
            "keep"
        );
        // A destination that is a file, not a folder.
        let a_file = base.join("a-file");
        std::fs::write(&a_file, "x").unwrap();
        assert!(relocate_to(&src, &a_file).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn relocate_proceeds_with_missing_source_file_marked_unavailable() {
        let base = std::env::temp_dir().join(format!(
            "darspack-relocatemissing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src = Library::new(base.join("library"));
        let mut conn = src.connect().unwrap();
        src.seed_sample(&mut conn).unwrap();
        let total = SAMPLE.len() as i64;
        let gone = src.list_files(&conn).unwrap().remove(0);
        std::fs::remove_file(
            src.root().join("files").join(&gone.stored_name),
        )
        .unwrap();
        drop(conn);

        // A missing stored file no longer blocks the move.
        let dest = base.join("moved");
        let landed = relocate_to(&src, &dest).unwrap();
        assert!(landed.ends_with("moved"));
        assert!(!dest.join("files").join(&gone.stored_name).exists());

        let dest_lib = Library::new(dest.clone());
        let dest_conn = dest_lib.connect().unwrap();
        assert_eq!(dest_lib.summary(&dest_conn).unwrap().total, total);
        let rows = dest_lib.list_files(&dest_conn).unwrap();
        assert_eq!(rows.len() as i64, total);
        let missing_row = rows.iter().find(|f| f.id == gone.id).unwrap();
        assert!(!missing_row.available);
        for f in rows.iter().filter(|f| f.id != gone.id) {
            assert!(f.available, "{}", f.stored_name);
            let copied = dest.join("files").join(&f.stored_name);
            assert!(copied.is_file(), "{}", f.stored_name);
            assert_eq!(hash_file(&copied).unwrap(), f.sha256);
        }
        // The missing count is reported in the destination log.
        let detail: String = dest_conn
            .query_row(
                "SELECT detail FROM activity_log WHERE action = 'relocate' \
                 ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(detail.contains("1 missing"), "{detail}");

        // The source library keeps every row.
        let src_conn = src.connect().unwrap();
        assert_eq!(src.summary(&src_conn).unwrap().total, total);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn switch_target_accepts_library_and_empty_folder_only() {
        let base = std::env::temp_dir().join(format!(
            "darspack-switchtest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let current = Library::new(base.join("current"));
        let conn = current.connect().unwrap();
        drop(conn);

        // The current folder itself, and a folder inside it.
        assert!(validate_switch_target(current.root(), current.root()).is_err());
        assert!(validate_switch_target(
            current.root(),
            &base.join("current/inner")
        )
        .is_err());
        // A missing folder.
        assert!(validate_switch_target(
            current.root(),
            &base.join("does-not-exist")
        )
        .is_err());
        // A non-empty folder without a catalog.
        let junk = base.join("junk");
        std::fs::create_dir_all(&junk).unwrap();
        std::fs::write(junk.join("note.txt"), "x").unwrap();
        assert!(validate_switch_target(current.root(), &junk).is_err());
        // A folder whose catalog.db is not a catalog at all.
        let bogus = base.join("bogus");
        std::fs::create_dir_all(&bogus).unwrap();
        std::fs::write(bogus.join("catalog.db"), "not sqlite").unwrap();
        assert!(validate_switch_target(current.root(), &bogus).is_err());

        // An existing library opens.
        let other = Library::new(base.join("other-library"));
        let mut conn = other.connect().unwrap();
        other.seed_sample(&mut conn).unwrap();
        drop(conn);
        let accepted = validate_switch_target(current.root(), other.root()).unwrap();
        assert!(accepted.ends_with("other-library"));

        // An empty folder becomes a new library.
        let empty = base.join("empty-folder");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(validate_switch_target(current.root(), &empty).is_ok());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn absolute_lexical_collapses_dot_segments() {
        let joined = absolute_lexical(Path::new("a/b/../c/./d"));
        assert!(joined.ends_with(Path::new("a").join("c").join("d")));
        assert!(joined.is_absolute());
    }

    #[test]
    fn default_library_path_ends_with_library_folder() {
        let path = default_library_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("DarsPackTauriLibrary")
        );
    }

    #[test]
    fn plain_stored_name_rules() {
        assert!(is_plain_stored_name("000001.pdf"));
        assert!(is_plain_stored_name("000001~2.txt"));
        assert!(!is_plain_stored_name(""));
        assert!(!is_plain_stored_name("."));
        assert!(!is_plain_stored_name(".."));
        assert!(!is_plain_stored_name("../catalog.db"));
        assert!(!is_plain_stored_name("a/b.txt"));
        assert!(!is_plain_stored_name("a\\b.txt"));
        assert!(!is_plain_stored_name("C:catalog.db"));
        assert!(!is_plain_stored_name("name."));
        assert!(!is_plain_stored_name("name "));
        assert!(!is_plain_stored_name("a\0b.txt"));
    }

    #[test]
    fn import_temp_paths_are_unique_across_threads() {
        let dir = std::env::temp_dir().join("darspack-tmp-unique");
        let mut all: std::collections::HashSet<PathBuf> = Default::default();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..4 {
                let dir = &dir;
                handles.push(
                    scope.spawn(move || {
                        (0..50).map(|_| import_temp_path(dir)).collect::<Vec<_>>()
                    }),
                );
            }
            for handle in handles {
                for path in handle.join().unwrap() {
                    assert!(all.insert(path));
                }
            }
        });
        assert_eq!(all.len(), 200);
    }

    #[test]
    fn connect_existing_refuses_missing_and_connect_creates() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-connectexisting-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        assert!(lib.connect_existing().is_err());
        assert!(!dir.exists(), "refused open created nothing");
        let conn = lib.connect().unwrap();
        drop(conn);
        assert!(dir.join("catalog.db").is_file());
        assert!(lib.connect_existing().is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_does_not_reconcile_availability_flags() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-connectreconcile-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        drop(conn);
        let stored_path = dir.join("files").join(&victim.stored_name);
        std::fs::remove_file(&stored_path).unwrap();

        // Opening the catalog alone leaves the stored flag as it
        // is; listing is the path that refreshes it.
        let conn = lib.connect_existing().unwrap();
        let flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![victim.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag, 1, "open alone does not refresh the flag");
        let rows = lib.list_files(&conn).unwrap();
        assert!(
            !rows.iter().find(|f| f.id == victim.id).unwrap().available,
            "listing marks the missing file unavailable"
        );
        drop(conn);

        // A file that comes back is picked up by listing too,
        // not by reopening.
        std::fs::write(&stored_path, "back again\n").unwrap();
        let conn = lib.connect_existing().unwrap();
        let flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![victim.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag, 0, "reopening alone does not refresh the flag");
        let rows = lib.list_files(&conn).unwrap();
        assert!(
            rows.iter().find(|f| f.id == victim.id).unwrap().available,
            "listing marks the returned file available again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_rejects_crafted_trash_name_without_touching_outside() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-purgetest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        lib.delete_files(&mut conn, &[victim.id]).unwrap();
        let total_before = lib.summary(&conn).unwrap().total;

        // A name reaching from the trash folder to the catalog
        // must be refused before anything is removed.
        let crafted = "../../catalog.db".to_string();
        assert!(lib.purge_trash(&mut conn, &[crafted]).is_err());
        assert!(dir.join("catalog.db").is_file());
        assert_eq!(lib.summary(&conn).unwrap().total, total_before);

        // A legitimate purge still works after the refusal.
        let trash_name = lib.list_trash()[0].trash_name.clone();
        assert_eq!(lib.purge_trash(&mut conn, &[trash_name]).unwrap().done, 1);
        assert!(lib.list_trash().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_rejects_crafted_stored_name_before_any_move() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-deletecrafted-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files = lib.list_files(&conn).unwrap();
        let good = files[0].clone();
        let bad = files[1].clone();
        conn.execute(
            "UPDATE files SET stored_name = '../catalog.db' WHERE id = ?1",
            rusqlite::params![bad.id],
        )
        .unwrap();
        let total_before = lib.summary(&conn).unwrap().total;

        // The batch carries one good id and one crafted row:
        // the whole call refuses and nothing moves.
        assert!(lib.delete_files(&mut conn, &[good.id, bad.id]).is_err());
        assert_eq!(lib.summary(&conn).unwrap().total, total_before);
        assert!(dir.join("catalog.db").is_file());
        assert!(dir.join("files").join(&good.stored_name).is_file());
        assert!(lib.list_trash().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_rejects_crafted_names_before_any_move() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-restorecrafted-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        lib.delete_files(&mut conn, &[victim.id]).unwrap();
        let trash_name = lib.list_trash()[0].trash_name.clone();
        let total_before = lib.summary(&conn).unwrap().total;

        // Crafted supplied name.
        assert!(lib
            .restore_trash(&mut conn, &["../../catalog.db".to_string()])
            .is_err());
        assert!(dir.join("catalog.db").is_file());

        // Crafted stored name inside a real sidecar.
        let sidecar_path = dir
            .join("files/.trash_meta")
            .join(format!("{trash_name}.json"));
        let mut v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&sidecar_path).unwrap()).unwrap();
        v["stored_name"] = serde_json::json!("../evil.txt");
        std::fs::write(&sidecar_path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        assert!(lib.restore_trash(&mut conn, &[trash_name.clone()]).is_err());
        assert_eq!(lib.summary(&conn).unwrap().total, total_before);
        assert!(dir.join("files/.trash").join(&trash_name).is_file());
        assert!(!dir.join("files/evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_failure_mid_batch_keeps_rows_and_files_consistent() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-deletefail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files = lib.list_files(&conn).unwrap();
        let good = files[0].clone();
        let bad = files[1].clone();
        let total_before = lib.summary(&conn).unwrap().total;

        // A directory where the sidecar file belongs makes the
        // second move fail after its rename step.
        let blocked_sidecar = dir
            .join("files/.trash_meta")
            .join(format!("{}.json", bad.stored_name));
        std::fs::create_dir_all(&blocked_sidecar).unwrap();

        let outcome = lib.delete_files(&mut conn, &[good.id, bad.id]).unwrap();
        assert_eq!(outcome.done, 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].name, bad.original_name);
        assert!(!outcome.failed[0].message.is_empty());

        // The good file completed: row gone, trash file and
        // sidecar in place.
        assert_eq!(lib.summary(&conn).unwrap().total, total_before - 1);
        assert!(!dir.join("files").join(&good.stored_name).is_file());
        assert!(dir.join("files/.trash").join(&good.stored_name).is_file());
        // The failed file was put back: row present, library
        // file present, no trash copy left behind.
        let still_there: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE id = ?1",
                rusqlite::params![bad.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still_there, 1);
        assert!(dir.join("files").join(&bad.stored_name).is_file());
        assert!(!dir.join("files/.trash").join(&bad.stored_name).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_failure_mid_batch_keeps_trash_and_rows_consistent() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-restorefail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files = lib.list_files(&conn).unwrap();
        let unique: Vec<FileRow> = files
            .iter()
            .filter(|f| {
                files
                    .iter()
                    .filter(|o| o.original_name == f.original_name)
                    .count()
                    == 1
            })
            .cloned()
            .collect();
        let good = unique[0].clone();
        let bad = unique[1].clone();
        lib.delete_files(&mut conn, &[good.id, bad.id]).unwrap();
        let trash = lib.list_trash();
        let good_trash = trash
            .iter()
            .find(|e| e.original_name == good.original_name)
            .unwrap()
            .trash_name
            .clone();
        let bad_trash = trash
            .iter()
            .find(|e| e.original_name == bad.original_name)
            .unwrap()
            .trash_name
            .clone();
        let total_before = lib.summary(&conn).unwrap().total;

        // Occupy both the original stored path (forcing the
        // generated-name branch) and the predicted generated
        // path with directories, so the rename fails. The
        // predicted id is the current maximum plus one.
        let ext = bad
            .stored_name
            .rsplit('.')
            .next()
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let predicted = lib
            .list_files(&conn)
            .unwrap()
            .iter()
            .map(|f| f.id)
            .max()
            .unwrap_or(0)
            + 1;
        std::fs::create_dir_all(dir.join("files").join(&bad.stored_name)).unwrap();
        std::fs::create_dir_all(dir.join("files").join(format!("{predicted:06}{ext}")))
            .unwrap();

        // Bad entry first: the batch continues with the good one.
        let outcome = lib
            .restore_trash(&mut conn, &[bad_trash.clone(), good_trash.clone()])
            .unwrap();
        assert_eq!(outcome.done, 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].name, bad_trash);
        assert_eq!(lib.summary(&conn).unwrap().total, total_before + 1);
        // Failed entry: trash file and sidecar untouched, no row.
        assert!(dir.join("files/.trash").join(&bad_trash).is_file());
        assert!(dir
            .join("files/.trash_meta")
            .join(format!("{bad_trash}.json"))
            .is_file());
        let bad_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE original_name = ?1",
                rusqlite::params![bad.original_name],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bad_rows, 0);
        // Good entry restored with its file back in the library.
        let restored = lib.list_files(&conn).unwrap();
        assert!(restored.iter().any(|f| f.original_name == good.original_name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_rename_failure_cleans_temp_and_continues() {
        let base = std::env::temp_dir().join(format!(
            "darspack-importfail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("a-bad.txt"), "bad content\n").unwrap();
        std::fs::write(src_dir.join("b-good.md"), "good content\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        // A directory at the first generated stored path makes
        // that rename fail; a different extension keeps the
        // second file on a different generated path.
        std::fs::create_dir_all(base.join("library/files/000001.txt")).unwrap();

        let report = lib
            .import_paths(
                &mut conn,
                &[src_dir.to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(report.failed, vec!["a-bad.txt".to_string()]);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(lib.summary(&conn).unwrap().total, 1);
        let rows = lib.list_files(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(base
            .join("library/files")
            .join(&rows[0].stored_name)
            .is_file());
        // No temp file of the failed attempt remains, and the
        // blocking directory is untouched.
        let leftovers: Vec<String> = std::fs::read_dir(base.join("library/files"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".imp_tmp_"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert!(base.join("library/files/000001.txt").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_never_overwrites_orphan_of_reused_id() {
        let base = std::env::temp_dir().join(format!(
            "darspack-orphanimport-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("first.txt"), "orphan content\n").unwrap();
        std::fs::write(src_dir.join("second.txt"), "new content\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let first = lib
            .import_paths(
                &mut conn,
                &[src_dir.join("first.txt").to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(first.imported.len(), 1);
        let first_id = first.imported[0].file_id;

        // The row goes away but its file stays: an orphan at the
        // generated name SQLite would hand out again.
        conn.execute(
            "DELETE FROM files WHERE id = ?1",
            rusqlite::params![first_id],
        )
        .unwrap();
        let orphan = base.join("library/files/000001.txt");
        assert_eq!(std::fs::read_to_string(&orphan).unwrap(), "orphan content\n");

        let second = lib
            .import_paths(
                &mut conn,
                &[src_dir.join("second.txt").to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(second.imported.len(), 1);
        assert!(second.failed.is_empty());
        let rows = lib.list_files(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].stored_name, "000002.txt");
        assert_eq!(
            std::fs::read_to_string(base.join("library/files").join(&rows[0].stored_name))
                .unwrap(),
            "new content\n"
        );
        assert_eq!(std::fs::read_to_string(&orphan).unwrap(), "orphan content\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_never_overwrites_orphan_at_original_name() {
        let base = std::env::temp_dir().join(format!(
            "darspack-orphanrestore-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("keep.txt"), "trashed content\n").unwrap();
        std::fs::write(src_dir.join("other.txt"), "other content\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[
                    src_dir.join("keep.txt").to_string_lossy().into_owned(),
                    src_dir.join("other.txt").to_string_lossy().into_owned(),
                ],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 2);
        let keep_id = report.imported[0].file_id;
        let outcome = lib.delete_files(&mut conn, &[keep_id]).unwrap();
        assert_eq!(outcome.done, 1);
        let trash_name = lib.list_trash()[0].trash_name.clone();

        // An orphan file now sits at the trashed file's original
        // stored name, forcing the generated-name fallback.
        std::fs::write(
            base.join("library/files/000001.txt"),
            "orphan content\n",
        )
        .unwrap();

        let outcome = lib.restore_trash(&mut conn, &[trash_name]).unwrap();
        assert_eq!(outcome.done, 1);
        assert!(outcome.failed.is_empty());
        assert_eq!(
            std::fs::read_to_string(base.join("library/files/000001.txt")).unwrap(),
            "orphan content\n"
        );
        let rows = lib.list_files(&conn).unwrap();
        let restored = rows
            .iter()
            .find(|f| f.original_name == "keep.txt")
            .unwrap();
        assert_ne!(restored.stored_name, "000001.txt");
        assert_eq!(
            std::fs::read_to_string(
                base.join("library/files").join(&restored.stored_name)
            )
            .unwrap(),
            "trashed content\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_file_reconciled_and_reimport_repairs() {
        let base = std::env::temp_dir().join(format!(
            "darspack-repairtest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        let src_file = src_dir.join("doc.txt");
        std::fs::write(&src_file, "repair me\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let path = vec![src_file.to_string_lossy().into_owned()];
        let report = lib
            .import_paths(&mut conn, &path, Some("1405-1406".to_string()), false, false)
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        let row = lib.list_files(&conn).unwrap().remove(0);
        assert!(row.available);

        // External removal: listing marks the row unavailable
        // and persists the flag.
        std::fs::remove_file(base.join("library/files").join(&row.stored_name)).unwrap();
        let rows = lib.list_files(&conn).unwrap();
        assert!(!rows[0].available);
        let stored_flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![row.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_flag, 0);
        drop(conn);

        // Reopening keeps the flag, and re-importing the same
        // content repairs the row instead of skipping it.
        let mut conn = lib.connect().unwrap();
        let report = lib
            .import_paths(&mut conn, &path, Some("1405-1406".to_string()), false, false)
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].file_id, row.id);
        assert!(report.skipped.is_empty());
        assert!(report.failed.is_empty());
        assert_eq!(lib.summary(&conn).unwrap().total, 1);
        assert!(base.join("library/files").join(&row.stored_name).is_file());
        let rows = lib.list_files(&conn).unwrap();
        assert!(rows[0].available);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_blocks_executable_extension_and_reports_failed() {
        let base = std::env::temp_dir().join(format!(
            "darspack-blockimport-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("tool.exe"), "MZ fake\n").unwrap();
        std::fs::write(src_dir.join("notes.txt"), "notes\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[src_dir.to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(report.failed, vec!["tool.exe".to_string()]);
        assert_eq!(report.imported.len(), 1);
        assert_eq!(lib.summary(&conn).unwrap().total, 1);
        let regular: Vec<_> = std::fs::read_dir(base.join("library/files"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file())
            .collect();
        assert_eq!(regular.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn symlinked_folder_is_reported_not_followed() {
        let base = std::env::temp_dir().join(format!(
            "darspack-linkimport-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let real = base.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("inner.txt"), "inner\n").unwrap();
        let good = base.join("good.txt");
        std::fs::write(&good, "good\n").unwrap();
        let link = base.join("linkdir");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&real, &link);
        #[cfg(not(windows))]
        let created = std::os::unix::fs::symlink(&real, &link);
        if created.is_err() {
            // Link creation needs extra privilege on some setups;
            // the import assertions only run where a link exists.
            let _ = std::fs::remove_dir_all(&base);
            return;
        }

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[
                    link.to_string_lossy().into_owned(),
                    good.to_string_lossy().into_owned(),
                ],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.skipped_paths.len(), 1);
        assert!(report.skipped_paths[0].contains("linkdir"));
        assert_eq!(lib.summary(&conn).unwrap().total, 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_and_sidecarless_trash_entries_surface_and_purge() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-corrupttrash-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        lib.delete_files(&mut conn, &[victim.id]).unwrap();
        let trash_name = lib.list_trash()[0].trash_name.clone();

        // Corrupt the sidecar JSON, and add a trash file with
        // no sidecar at all.
        let sidecar_path = dir
            .join("files/.trash_meta")
            .join(format!("{trash_name}.json"));
        std::fs::write(&sidecar_path, "not json\n").unwrap();
        std::fs::write(dir.join("files/.trash/000777.txt"), "orphan\n").unwrap();

        let entries = lib.list_trash();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.trash_name == trash_name));
        assert!(entries.iter().any(|e| e.trash_name == "000777.txt"));

        // Emptying the trash removes both kinds of entry.
        let outcome = lib.empty_trash(&mut conn).unwrap();
        assert_eq!(outcome.done, 2);
        assert!(outcome.failed.is_empty());
        assert!(lib.list_trash().is_empty());
        assert!(!dir.join("files/.trash").join(&trash_name).exists());
        assert!(!dir.join("files/.trash/000777.txt").exists());
        assert!(!sidecar_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_reports_blocked_entry_and_continues() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-purgepartial-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files = lib.list_files(&conn).unwrap();
        lib.delete_files(&mut conn, &[files[0].id, files[1].id])
            .unwrap();
        let trash = lib.list_trash();
        assert_eq!(trash.len(), 2);
        let blocked = trash[0].trash_name.clone();
        let free = trash[1].trash_name.clone();

        // A directory where the first entry's sidecar belongs
        // makes that entry's removal fail after its trash file
        // is gone; the other entry still purges.
        let blocked_sidecar = dir
            .join("files/.trash_meta")
            .join(format!("{blocked}.json"));
        std::fs::remove_file(&blocked_sidecar).unwrap();
        std::fs::create_dir_all(&blocked_sidecar).unwrap();

        let outcome = lib
            .purge_trash(&mut conn, &[blocked.clone(), free.clone()])
            .unwrap();
        assert_eq!(outcome.done, 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].name, blocked);
        assert!(!outcome.failed[0].message.is_empty());
        assert!(!dir.join("files/.trash").join(&free).exists());
        assert!(!dir
            .join("files/.trash_meta")
            .join(format!("{free}.json"))
            .exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_meta_rejects_out_of_bounds_values() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-metabounds-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let target = lib.list_files(&conn).unwrap().remove(0);

        fn draft(id: i64) -> UpdateMeta {
            UpdateMeta {
                file_id: id,
                subject_name: "ریاضی".to_string(),
                chapter: Some(1),
                lesson: Some(2),
                kind: Some("جزوه".to_string()),
                school_year: Some("1405-1406".to_string()),
                note: "یادداشت".to_string(),
                tags: vec!["مهم".to_string()],
            }
        }

        let mut m = draft(target.id);
        m.chapter = Some(0);
        assert!(lib.update_meta(&mut conn, &m).is_err());
        let mut m = draft(target.id);
        m.lesson = Some(-1);
        assert!(lib.update_meta(&mut conn, &m).is_err());
        let mut m = draft(target.id);
        m.note = "x".repeat(5001);
        assert!(lib.update_meta(&mut conn, &m).is_err());
        let mut m = draft(target.id);
        m.subject_name = "س".repeat(121);
        assert!(lib.update_meta(&mut conn, &m).is_err());
        let mut m = draft(target.id);
        m.tags = vec!["x".repeat(101)];
        assert!(lib.update_meta(&mut conn, &m).is_err());
        let mut m = draft(target.id);
        m.kind = Some(String::new());
        assert!(lib.update_meta(&mut conn, &m).is_err());

        // An empty subject remains legitimate: it clears the
        // subject and leaves the file unclassified, as before.
        let mut m = draft(target.id);
        m.subject_name = String::new();
        let updated = lib.update_meta(&mut conn, &m).unwrap();
        assert_eq!(updated.subject_name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crafted_stored_name_counts_as_missing_on_list_and_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-craftedrow-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        conn.execute(
            "UPDATE files SET stored_name = '../catalog.db' WHERE id = ?1",
            rusqlite::params![victim.id],
        )
        .unwrap();

        // Listing never joins the crafted name onto a path: the
        // row reads as missing and the flag is persisted, while
        // every untouched row stays available.
        let rows = lib.list_files(&conn).unwrap();
        let row = rows.iter().find(|f| f.id == victim.id).unwrap();
        assert!(!row.available);
        assert!(rows
            .iter()
            .filter(|f| f.id != victim.id)
            .all(|f| f.available));
        let flag: i64 = conn
            .query_row(
                "SELECT available FROM files WHERE id = ?1",
                rusqlite::params![victim.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag, 0);
        assert!(dir.join("catalog.db").is_file());
        drop(conn);

        // Listing after a reopen reads the same way.
        let conn = lib.connect().unwrap();
        let rows = lib.list_files(&conn).unwrap();
        assert!(!rows.iter().find(|f| f.id == victim.id).unwrap().available);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relocate_rejects_crafted_stored_name_and_leaves_source() {
        let base = std::env::temp_dir().join(format!(
            "darspack-reloccrafted-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src = Library::new(base.join("library"));
        let mut conn = src.connect().unwrap();
        src.seed_sample(&mut conn).unwrap();
        let victim = src.list_files(&conn).unwrap().remove(0);
        conn.execute(
            "UPDATE files SET stored_name = '../catalog.db' WHERE id = ?1",
            rusqlite::params![victim.id],
        )
        .unwrap();
        drop(conn);

        let dest = base.join("moved");
        assert!(relocate_to(&src, &dest).is_err());
        assert!(!dest.exists(), "partial destination was cleaned up");
        assert!(base.join("library/catalog.db").is_file());
        let conn = src.connect().unwrap();
        assert_eq!(
            src.summary(&conn).unwrap().total,
            SAMPLE.len() as i64
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn seed_failure_removes_written_files_and_allows_retry() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-seedfail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();

        // A directory where the second file's stored copy belongs
        // makes that rename fail after the first file was written.
        let blocker = dir.join("files/000002.txt");
        std::fs::create_dir_all(&blocker).unwrap();
        assert!(lib.seed_sample(&mut conn).is_err());

        // The transaction rolled back and every written file was
        // removed; only the caller's blocking directory remains.
        assert_eq!(lib.summary(&conn).unwrap().total, 0);
        let names: Vec<String> = std::fs::read_dir(dir.join("files"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["000002.txt".to_string()]);
        assert!(blocker.is_dir());

        std::fs::remove_dir_all(&blocker).unwrap();
        assert_eq!(lib.seed_sample(&mut conn).unwrap(), SAMPLE.len());
        assert_eq!(
            lib.summary(&conn).unwrap().total,
            SAMPLE.len() as i64
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
