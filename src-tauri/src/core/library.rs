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

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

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
        std::fs::create_dir_all(self.root.join("files")).map_err(err_text)?;
        let mut conn = db::connect(&self.db_path()).map_err(err_text)?;
        db::init_schema(&mut conn).map_err(err_text)?;
        Ok(conn)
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

        let mut tag_stmt = conn
            .prepare(
                "SELECT t.name FROM tags t \
                 JOIN file_tags ft ON ft.tag_id = t.id \
                 WHERE ft.file_id = ?1 ORDER BY t.name",
            )
            .map_err(err_text)?;
        for row in rows.iter_mut() {
            if let Some(issue) = issues.get(&row.id) {
                row.issue = issue.clone();
            }
            let tags = tag_stmt
                .query_map(params![row.id], |r| r.get::<_, String>(0))
                .map_err(err_text)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(err_text)?;
            row.tags = tags;
        }

        Ok(rows)
    }

    /// Replace one file's editable metadata in a single transaction.
    pub fn update_meta(
        &self,
        conn: &mut Connection,
        meta: &UpdateMeta,
    ) -> Result<FileRow, String> {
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

        self.list_files(conn)?
            .into_iter()
            .find(|f| f.id == meta.file_id)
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
        let tx = conn.transaction().map_err(err_text)?;
        for (idx, spec) in SAMPLE.iter().enumerate() {
            let tmp_path = files_dir.join(format!(".seed_tmp_{idx}"));
            std::fs::write(&tmp_path, spec.content).map_err(err_text)?;
            let sha = sha256_hex(spec.content.as_bytes());
            let size = spec.content.len() as i64;

            let subject_id: Option<i64> = match spec.subject {
                Some(name) => db::get_or_create(&tx, "subjects", name).map_err(err_text)?,
                None => None,
            };

            tx.execute(
                "INSERT INTO files(stored_name, original_name, name_norm, size_bytes, \
                 sha256, imported_at, subject_id, chapter, lesson, school_year, \
                 kind, note, available) \
                 VALUES ('', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1)",
                params![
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
            let id = tx.last_insert_rowid();

            let ext = spec
                .original_name
                .rsplit('.')
                .next()
                .filter(|e| !e.is_empty())
                .unwrap_or("txt");
            let stored_name = format!("{id:06}.{ext}");
            std::fs::rename(&tmp_path, files_dir.join(&stored_name)).map_err(err_text)?;
            tx.execute(
                "UPDATE files SET stored_name = ?1 WHERE id = ?2",
                params![stored_name, id],
            )
            .map_err(err_text)?;

            for tag in spec.tags {
                if let Some(tag_id) = db::get_or_create(&tx, "tags", tag).map_err(err_text)? {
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
        tx.commit().map_err(err_text)?;
        Ok(SAMPLE.len())
    }

    /// List what waits in the trash (metadata sidecars), newest first.
    pub fn list_trash(&self) -> Vec<TrashEntry> {
        let meta_dir = self.root.join("files").join(".trash_meta");
        let Ok(read) = std::fs::read_dir(&meta_dir) else {
            return Vec::new();
        };
        let mut entries: Vec<TrashEntry> = Vec::new();
        for item in read.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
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
            if size_bytes == 0 && !stored_name.is_empty() {
                let trashed = self
                    .root
                    .join("files")
                    .join(".trash")
                    .join(&stored_name);
                if let Ok(md) = std::fs::metadata(&trashed) {
                    size_bytes = md.len() as i64;
                }
            }
            let trash_name = get_str(&["trash_name"]).unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            entries.push(TrashEntry {
                trash_name,
                original_name: get_str(&["original_name", "name"])
                    .unwrap_or_else(|| stored_name.clone()),
                stored_name,
                subject_name: get_str(&["subject", "subject_name"]),
                kind: get_str(&["kind"]),
                size_bytes,
                deleted_at: get_str(&["deleted_at", "deleted", "ts"]),
            });
        }
        entries.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at));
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

/// Expand picker paths (files and/or folders) into a flat file list.
/// Folders walk recursively, sorted by name; dotfiles and dot-directories
/// are skipped.
fn collect_import_files(paths: &[String]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in &entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.is_file() {
                out.push(path);
            }
        }
        for entry in &entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            }
        }
    }

    let mut out = Vec::new();
    for p in paths {
        let path = PathBuf::from(p);
        if path.is_dir() {
            walk(&path, &mut out);
        } else if path.is_file() {
            out.push(path);
        }
    }
    out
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
        let sources = collect_import_files(paths);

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
        let tx = conn.transaction().map_err(err_text)?;
        let mut report = ImportReport::default();
        let mut tmp_counter = 0u32;

        for src in &sources {
            let Some(file_name_os) = src.file_name() else {
                continue;
            };
            let original_name = file_name_os.to_string_lossy().into_owned();
            tmp_counter += 1;
            let tmp_path = files_dir.join(format!(".imp_tmp_{}_{}", std::process::id(), tmp_counter));

            if std::fs::copy(src, &tmp_path).is_err() {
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

            // Import-time duplicate check: same content already present →
            // skip the copy, remember the saved bytes, and say so.
            let existing: Option<String> = tx
                .query_row(
                    "SELECT original_name FROM files WHERE sha256 = ?1 LIMIT 1",
                    params![sha],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err_text)?;
            if let Some(duplicate_of) = existing {
                if !keep_duplicate {
                    let _ = std::fs::remove_file(&tmp_path);
                    tx.execute(
                        "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                         VALUES (?1, ?2, ?3, ?4)",
                        params![now_iso(), sha, tmp_len as i64, original_name],
                    )
                    .map_err(err_text)?;
                    report.skipped.push(SkippedDuplicate {
                        name: original_name,
                        duplicate_of,
                    });
                    continue;
                }
            }

            let id: i64 = tx
                .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM files", [], |r| r.get(0))
                .map_err(err_text)?;
            let ext = src
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            let stored_name = format!("{id:06}{ext}");
            if std::fs::rename(&tmp_path, files_dir.join(&stored_name)).is_err() {
                report.failed.push(original_name);
                continue;
            }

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
                    tmp_len as i64,
                    sha,
                    now_iso(),
                    stored_chapter,
                    stored_lesson,
                    stamp_year,
                    stored_kind,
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
                chapter: stored_chapter,
                lesson: stored_lesson,
                kind: stored_kind,
                tags: Vec::new(),
                subject_confidence: suggestion_confidence,
                source: suggestion_source,
            });
        }

        db::log(
            &tx,
            "import",
            &format!("{} files", report.imported.len()),
        )
        .map_err(err_text)?;
        tx.commit().map_err(err_text)?;
        Ok(report)
    }

    /// Move files to the trash (physical move + metadata sidecar),
    /// mirroring the Python app's `.trash` / `.trash_meta` layout.
    pub fn delete_files(
        &self,
        conn: &mut Connection,
        ids: &[i64],
    ) -> Result<usize, String> {
        if ids.is_empty() {
            return Ok(0);
        }
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");
        std::fs::create_dir_all(&trash_dir).map_err(err_text)?;
        std::fs::create_dir_all(&meta_dir).map_err(err_text)?;

        let tx = conn.transaction().map_err(err_text)?;
        let mut moved = 0usize;
        for id in ids {
            let row = tx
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
                continue;
            };

            let subject_name: Option<String> = match subject_id {
                Some(sid) => tx
                    .query_row("SELECT name FROM subjects WHERE id = ?1", params![sid], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(err_text)?,
                None => None,
            };
            let tags: Vec<String> = {
                let mut stmt = tx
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

            let trash_name = trash_candidate_name(&stored_name, &trash_dir);
            let src_path = files_dir.join(&stored_name);
            if src_path.exists() {
                std::fs::rename(&src_path, trash_dir.join(&trash_name)).map_err(err_text)?;
            }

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
            std::fs::write(
                meta_dir.join(format!("{trash_name}.json")),
                sidecar_text,
            )
            .map_err(err_text)?;

            tx.execute("DELETE FROM files WHERE id = ?1", params![id])
                .map_err(err_text)?;
            moved += 1;
        }
        db::log(&tx, "delete_to_trash", &format!("{moved} files")).map_err(err_text)?;
        tx.commit().map_err(err_text)?;
        Ok(moved)
    }

    /// Restore trash entries (by trash name) back into the library.
    pub fn restore_trash(
        &self,
        conn: &mut Connection,
        trash_names: &[String],
    ) -> Result<usize, String> {
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");

        let tx = conn.transaction().map_err(err_text)?;
        let mut restored = 0usize;
        for name in trash_names {
            let sidecar_path = meta_dir.join(format!("{name}.json"));
            let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let trash_path = trash_dir.join(name);
            if !trash_path.is_file() {
                continue;
            }
            let get_str = |keys: &[&str]| -> Option<String> {
                keys.iter()
                    .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(str::to_string))
            };
            let original_name = get_str(&["original_name", "name"])
                .unwrap_or_else(|| name.clone());
            let orig_stored = get_str(&["stored_name"]).unwrap_or_else(|| name.clone());

            let subject_id: Option<i64> = match get_str(&["subject", "subject_name"]) {
                Some(subject) if !subject.trim().is_empty() => {
                    db::get_or_create(&tx, "subjects", &subject).map_err(err_text)?
                }
                _ => None,
            };

            let id: i64 = tx
                .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM files", [], |r| r.get(0))
                .map_err(err_text)?;
            let stored_name = if files_dir.join(&orig_stored).exists() {
                let ext = orig_stored
                    .rsplit('.')
                    .next()
                    .filter(|e| !e.is_empty() && orig_stored.contains('.'))
                    .map(|e| format!(".{e}"))
                    .unwrap_or_default();
                format!("{id:06}{ext}")
            } else {
                orig_stored.clone()
            };
            std::fs::rename(&trash_path, files_dir.join(&stored_name)).map_err(err_text)?;

            let size_bytes = std::fs::metadata(files_dir.join(&stored_name))
                .map(|m| m.len() as i64)
                .unwrap_or(0);
            let sha = hash_file(&files_dir.join(&stored_name)).map_err(err_text)?;
            let chapter = v.get("chapter").and_then(|x| x.as_i64());
            let lesson = v.get("lesson").and_then(|x| x.as_i64());
            let school_year = get_str(&["school_year"]);
            let kind = get_str(&["kind"])
                .and_then(|k| db::resolve_kind(&k).map(str::to_string));
            let note = get_str(&["note"]).unwrap_or_default();
            let imported_at = get_str(&["imported_at"]).unwrap_or_else(now_iso);

            tx.execute(
                "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, \
                 sha256, imported_at, subject_id, chapter, lesson, school_year, kind, \
                 note, available) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1)",
                params![
                    id,
                    stored_name,
                    original_name,
                    match_key(&original_name),
                    size_bytes,
                    sha,
                    imported_at,
                    subject_id,
                    chapter,
                    lesson,
                    school_year,
                    kind,
                    note,
                ],
            )
            .map_err(err_text)?;

            if let Some(tags) = v.get("tags").and_then(|t| t.as_array()) {
                for tag in tags.iter().filter_map(|t| t.as_str()) {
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

            let _ = std::fs::remove_file(&sidecar_path);
            restored += 1;
        }
        db::log(&tx, "restore_from_trash", &format!("{restored} files")).map_err(err_text)?;
        tx.commit().map_err(err_text)?;
        Ok(restored)
    }

    /// Permanently delete trash entries (file + sidecar). Irreversible —
    /// the UI always confirms before calling this.
    pub fn purge_trash(
        &self,
        conn: &mut Connection,
        trash_names: &[String],
    ) -> Result<usize, String> {
        let trash_dir = self.root.join("files").join(".trash");
        let meta_dir = self.root.join("files").join(".trash_meta");
        let mut purged = 0usize;
        for name in trash_names {
            let _ = std::fs::remove_file(trash_dir.join(name));
            let sidecar = meta_dir.join(format!("{name}.json"));
            if sidecar.exists() {
                let _ = std::fs::remove_file(&sidecar);
                purged += 1;
            }
        }
        let tx = conn.transaction().map_err(err_text)?;
        db::log(&tx, "purge_trash", &format!("{purged} files")).map_err(err_text)?;
        tx.commit().map_err(err_text)?;
        Ok(purged)
    }

    /// Permanently delete everything currently in the trash.
    pub fn empty_trash(&self, conn: &mut Connection) -> Result<usize, String> {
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

pub fn default_library_path() -> PathBuf {
    let home = home_dir();
    #[cfg(windows)]
    {
        home.join("Documents").join("DarsPackTauriLibrary")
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
/// parent references. Rows come from a catalog file that can be
/// copied around by hand, so a name like `../x` must never be able
/// to steer a copy outside the destination folder.
fn is_plain_stored_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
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

    // Preflight: every catalogued file must be present under a plain
    // stored name BEFORE anything is copied, so a broken source
    // fails fast instead of halfway through a long copy.
    for (stored_name, _sha, original_name) in &rows {
        if !is_plain_stored_name(stored_name) {
            cleanup_partial_dest(&dest_root, dest_existed);
            return Err(format!(
                "نام ذخیره‌شده‌ی نامعتبر در کاتالوگ: {original_name}"
            ));
        }
        if !src_files.join(stored_name).is_file() {
            cleanup_partial_dest(&dest_root, dest_existed);
            return Err(format!("فایل روی دیسک نیست: {original_name}"));
        }
    }

    // Copy each file and verify its hash at the destination.
    for (stored_name, expected_sha, _original) in &rows {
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
            let actual = hash_file(&dest_files.join(stored_name))?;
            if actual != *expected_sha {
                return Err(format!("بررسی ناموفق بود: {stored_name}"));
            }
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
        let detail = format!("{} files", rows.len());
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
        assert_eq!(moved, 1);
        assert_eq!(lib.summary(&conn).unwrap().total, (files.len() - 1) as i64);

        let trash = lib.list_trash();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].original_name, victim.original_name);
        let trash_name = trash[0].trash_name.clone();
        assert!(dir.join("files/.trash").join(&trash_name).is_file());

        let restored = lib.restore_trash(&mut conn, &[trash_name.clone()]).unwrap();
        assert_eq!(restored, 1);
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
        assert_eq!(purged, 1);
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
    fn relocate_refuses_missing_source_file_without_partial_dest() {
        let base = std::env::temp_dir().join(format!(
            "darspack-relocatemissing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let src = Library::new(base.join("library"));
        let mut conn = src.connect().unwrap();
        src.seed_sample(&mut conn).unwrap();
        let gone = src.list_files(&conn).unwrap().remove(0);
        std::fs::remove_file(
            src.root().join("files").join(&gone.stored_name),
        )
        .unwrap();
        drop(conn);

        let dest = base.join("moved");
        assert!(relocate_to(&src, &dest).is_err());
        // Nothing partial is left behind at the destination.
        assert!(!dest.exists());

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
}
