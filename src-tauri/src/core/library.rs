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

/// A permit to commit work against the catalog. `hold` returns
/// `Some` while the guarded operation is live; the returned
/// permit must be held across the commit or rename it guards,
/// and dropping it ends the hold. `None` means the operation
/// must abort without committing. Callers that need no permit
/// pass `None` for the gate itself.
pub trait CommitGate: Send + Sync {
    fn hold(&self) -> Option<Box<dyn Send + '_>>;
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
/// caller never has to guess whether the work happened. The ordered
/// `trash_names` and `restored_ids` name what succeeded, so a caller
/// never has to guess a resulting identifier from a non-unique name.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchOutcome {
    pub done: usize,
    pub failed: Vec<BatchFailure>,
    pub trash_names: Vec<String>,
    pub restored_ids: Vec<i64>,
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

/// One trash entry read and validated during phase 1 of a
/// restore, ready for the placeholder/finish pair below.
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

/// Generous caps for editable metadata text, counted in chars.
/// Legitimate values sit far below these; the caps only refuse
/// unbounded payloads before any row is touched.
const MAX_SUBJECT_CHARS: usize = 120;
const MAX_SCHOOL_YEAR_CHARS: usize = 64;
const MAX_NOTE_CHARS: usize = 2000;
const MAX_TAG_CHARS: usize = 64;
const MAX_TAGS: usize = 50;
/// Chapter and lesson numbers are 1-based and bounded, matching the
/// range the filename hints and the content detection accept.
const MAX_CHAPTER_OR_LESSON: i64 = 999;
const MAX_ORIGINAL_NAME_CHARS: usize = 500;
const MAX_STORED_NAME_CHARS: usize = 255;
const MAX_IMPORTED_AT_CHARS: usize = 64;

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

/// Age past which an interrupted attempt's leftovers (a
/// placeholder row, an unreferenced stored file, a temp file)
/// count as abandoned rather than still in flight.
const STALE_GRACE_SECS: i64 = 300;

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

    /// Open an existing library folder read-write without
    /// creating tables, sweeping placeholder rows, or quarantining
    /// orphans: the catalog file must already exist as a regular file
    /// (a symbolic link at the catalog path is refused), expected
    /// columns are validated, and ordered schema migrations run so a
    /// catalog written by an older version opens here too. This is the
    /// open to use when merely serving a library another process may be
    /// working in, where placeholder cleanup and orphan quarantine do
    /// not belong. The returned handle's `connect_existing_no_sweep`
    /// opens connections the same way.
    pub fn open_existing_readwrite_at(root: &Path) -> Result<Library, String> {
        let lib = Library::new(root.to_path_buf());
        let conn = lib.open_existing_catalog(false, true)?;
        drop(conn);
        Ok(lib)
    }

    /// Open the existing catalog read-write with no creation and no
    /// placeholder sweep. The catalog path must be a regular file,
    /// not a symbolic link; expected columns are validated and ordered
    /// migrations run.
    pub fn connect_existing_no_sweep(&self) -> Result<Connection, String> {
        self.open_existing_catalog(false, true)
    }

    /// Shared no-create open: refuse a missing catalog, open it
    /// read-write without creating the file, validate the expected
    /// columns, and run ordered migrations to the current schema.
    /// `sweep` keeps the desktop open's placeholder cleanup;
    /// `refuse_symlink` additionally refuses a catalog reached through
    /// a symbolic link.
    fn open_existing_catalog(
        &self,
        sweep: bool,
        refuse_symlink: bool,
    ) -> Result<Connection, String> {
        let catalog = self.db_path();
        let missing = || {
            "کتابخانه در این پوشه پیدا نشد؛ پوشه‌ی کتابخانه وجود ندارد یا هنوز ساخته نشده است."
                .to_string()
        };
        let metadata = std::fs::symlink_metadata(&catalog).map_err(|_| missing())?;
        if refuse_symlink && metadata.file_type().is_symlink() {
            return Err("کاتالوگ کتابخانه یک پیوند نمادین است و باز نشد.".to_string());
        }
        if !catalog.is_file() {
            return Err(missing());
        }
        let mut conn = db::open_existing_readwrite(&catalog).map_err(err_text)?;
        db::validate_expected_columns(&conn).map_err(err_text)?;
        db::migrate(&mut conn).map_err(err_text)?;
        db::validate_expected_columns(&conn).map_err(err_text)?;
        if sweep {
            let _ = self.sweep_stale_placeholders(&conn);
        }
        Ok(conn)
    }

    fn open_catalog(&self, create: bool) -> Result<Connection, String> {
        if create {
            std::fs::create_dir_all(self.root.join("files")).map_err(err_text)?;
            let mut conn = db::connect(&self.db_path()).map_err(err_text)?;
            db::init_schema(&mut conn).map_err(err_text)?;
            db::validate_expected_columns(&conn).map_err(err_text)?;
            // Opening a catalog only opens it and ensures the schema.
            // Availability flags are refreshed by the paths that report
            // them (`list_files`, `file_by_id`), so a plain open never
            // stats every stored file. Rows left with an empty stored
            // name by an interrupted import are a different matter:
            // stale ones are swept here (see the sweep's grace rule).
            let _ = self.sweep_stale_placeholders(&conn);
            // Files an interrupted attempt left behind in the
            // files folder follow the same grace rule: aged
            // unreferenced stored files are quarantined and
            // aged temp files reaped. Desktop open only.
            let _ = self.quarantine_orphans_and_reap_temps(&conn, SystemTime::now());
            Ok(conn)
        } else {
            // An existing folder only: never create the catalog, the
            // files folder, or any table. A catalog that vanished
            // after the check still refuses in the no-create open,
            // and a catalog missing expected columns refuses in the
            // validation instead of being silently rebuilt. The
            // desktop open keeps its placeholder sweep and orphan
            // quarantine, so crashes leave no stray numbered files
            // or temp copies behind.
            let conn = self.open_existing_catalog(true, false)?;
            let _ = self.quarantine_orphans_and_reap_temps(&conn, SystemTime::now());
            Ok(conn)
        }
    }

    /// Remove catalog rows left with an empty stored name by an
    /// interrupted import, restore, or seed attempt. Such a row is
    /// a placeholder: it was committed to reserve its id, and the
    /// file move plus the stored-name update never landed, so no
    /// file exists for it to name.
    ///
    /// A live import in another process holds a fresh placeholder
    /// only until its rename and update land, which follow the
    /// commit immediately. The sweep therefore deletes a row only
    /// when its import stamp is older than a short grace period,
    /// parsed safely. A stamp that does not parse proves nothing
    /// about the row's age, so such a row is always kept: deleting
    /// a row another process may still hold would strand the file
    /// that process is about to place under the row's name.
    /// Each delete is conditional on the id, the empty stored name,
    /// and the exact stamp read, inside one IMMEDIATE transaction.
    pub(crate) fn sweep_stale_placeholders(&self, conn: &Connection) -> Result<usize, String> {
        let mut stmt = conn
            .prepare("SELECT id, imported_at FROM files WHERE stored_name = ''")
            .map_err(err_text)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);
        let now = chrono::Local::now().naive_local();
        let stale: Vec<(i64, String)> = rows
            .into_iter()
            .filter(|(_, imported_at)| {
                match chrono::NaiveDateTime::parse_from_str(imported_at, "%Y-%m-%dT%H:%M:%S") {
                    Ok(stamp) => (now - stamp).num_seconds() > STALE_GRACE_SECS,
                    Err(_) => false,
                }
            })
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }
        immediate_write(conn, |c| {
            let mut removed = 0usize;
            for (id, imported_at) in &stale {
                let n = c
                    .execute(
                        "DELETE FROM files WHERE id = ?1 AND stored_name = '' \
                         AND imported_at = ?2",
                        params![id, imported_at],
                    )
                    .map_err(err_text)?;
                if n == 1 {
                    removed += 1;
                }
            }
            Ok(removed)
        })
    }

    /// Clean up what an interrupted attempt can leave behind in
    /// the files folder, judged against `now` with the same
    /// grace the placeholder sweep uses. Two kinds of leftover:
    ///
    /// - A regular file with a generated stored name that no
    ///   catalog row references, older than the grace, is moved
    ///   (never deleted) into `files/.orphans/`, keeping its
    ///   content reachable for inspection. Younger files and
    ///   referenced files are never touched, and non-numeric
    ///   names are left alone entirely.
    /// - Temp files older than the grace are removed: import
    ///   temps (`.imp_tmp_…`, `.imp_pkg_tmp_…`) in `files/`,
    ///   catalog snapshot files (`.catalog-snapshot-…`) at the
    ///   library root, and empty snapshot folders
    ///   (`.darspack-snapshot-…`) at the root. A snapshot folder
    ///   that still holds anything is left exactly as it is.
    ///
    /// Only regular files are ever moved or removed. Returns
    /// how many entries were handled. Runs on the desktop open
    /// path only, after the placeholder sweep.
    pub(crate) fn quarantine_orphans_and_reap_temps(
        &self,
        conn: &Connection,
        now: SystemTime,
    ) -> Result<usize, String> {
        fn is_stale(metadata: &std::fs::Metadata, now: SystemTime) -> bool {
            metadata
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .map(|age| age.as_secs() > STALE_GRACE_SECS as u64)
                .unwrap_or(false)
        }
        let files_dir = self.root.join("files");
        if !dir_is_plain(&files_dir) {
            return Ok(0);
        }
        let mut stmt = conn
            .prepare("SELECT stored_name FROM files WHERE stored_name <> ''")
            .map_err(err_text)?;
        let referenced: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(err_text)?
            .collect::<Result<HashSet<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);

        let mut handled = 0usize;
        let orphans_dir = files_dir.join(".orphans");
        let mut orphans_ready = false;
        let entries: Vec<PathBuf> = std::fs::read_dir(&files_dir)
            .map(|read| read.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        for path in &entries {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let Ok(md) = std::fs::symlink_metadata(path) else {
                continue;
            };
            if !md.is_file() {
                continue;
            }
            if name.starts_with(".imp_tmp_") || name.starts_with(".imp_pkg_tmp_") {
                if is_stale(&md, now) && std::fs::remove_file(path).is_ok() {
                    handled += 1;
                }
                continue;
            }
            if referenced.contains(&name)
                || !is_plain_stored_name(&name)
                || numeric_file_prefix(&name).is_none()
                || !is_stale(&md, now)
            {
                continue;
            }
            if !orphans_ready {
                ensure_dir_not_symlink(&orphans_dir)?;
                std::fs::create_dir_all(&orphans_dir).map_err(err_text)?;
                ensure_dir_not_symlink(&orphans_dir)?;
                orphans_ready = true;
            }
            let (stem, ext) = match name.rfind('.') {
                Some(dot) if dot > 0 => (name[..dot].to_string(), name[dot..].to_string()),
                _ => (name.clone(), String::new()),
            };
            let mut candidate = name.clone();
            let mut n = 1;
            while dir_entry_occupied(&orphans_dir, &candidate) {
                candidate = format!("{stem}~{n}{ext}");
                n += 1;
            }
            claim_move_no_overwrite(path, &orphans_dir.join(&candidate))?;
            handled += 1;
        }

        if dir_is_plain(&self.root) {
            let root_entries: Vec<PathBuf> = std::fs::read_dir(&self.root)
                .map(|read| read.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            for path in &root_entries {
                let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                let Ok(md) = std::fs::symlink_metadata(path) else {
                    continue;
                };
                if name.starts_with(".catalog-snapshot-") && md.is_file() {
                    if is_stale(&md, now) && std::fs::remove_file(path).is_ok() {
                        handled += 1;
                    }
                } else if name.starts_with(".darspack-snapshot-")
                    && md.is_dir()
                    && !md.file_type().is_symlink()
                    && is_stale(&md, now)
                    && std::fs::read_dir(path)
                        .map(|mut read| read.next().is_none())
                        .unwrap_or(false)
                    && std::fs::remove_dir(path).is_ok()
                {
                    handled += 1;
                }
            }
        }
        Ok(handled)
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
        self.reconcile_available_gated(conn, None)
    }

    /// Availability refresh that holds a commit-gate permit
    /// across its write transaction. The read and stat pass run
    /// unconditionally; when a write-back is needed and the
    /// gate refuses, no writes happen and the pass still
    /// reports success, since a stale flag is refreshed by the
    /// next pass that may write.
    pub fn reconcile_available_gated(
        &self,
        conn: &Connection,
        gate: Option<&dyn CommitGate>,
    ) -> Result<(), String> {
        let mut stmt = conn
            .prepare("SELECT id, stored_name, size_bytes, available FROM files")
            .map_err(err_text)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        drop(stmt);
        let files_dir = self.root.join("files");
        let mut updates: Vec<(i64, bool)> = Vec::new();
        for (id, stored_name, size_bytes, available) in &rows {
            let present = stored_file_available(&files_dir, stored_name, *size_bytes);
            if present != (*available != 0) {
                updates.push((*id, present));
            }
        }
        if updates.is_empty() {
            return Ok(());
        }
        let _permit: Option<Box<dyn Send + '_>> = match gate {
            None => None,
            Some(gate) => match gate.hold() {
                Some(permit) => Some(permit),
                None => return Ok(()),
            },
        };
        // One IMMEDIATE transaction for the write-back: the read
        // above ran in autocommit, so no deferred snapshot is held
        // across the upgrade to a write.
        immediate_write(conn, |c| {
            for (id, present) in &updates {
                c.execute(
                    "UPDATE files SET available = ?1 WHERE id = ?2 \
                     AND available <> ?1",
                    params![if *present { 1 } else { 0 }, id],
                )
                .map_err(err_text)?;
            }
            Ok(())
        })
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
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .map_err(err_text)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err_text)?;
        // Saturating arithmetic: a hand-edited catalog can carry
        // sizes no real file has, and the summary must saturate
        // instead of overflowing.
        let dup_wasted_bytes: i64 = groups.iter().fold(0i64, |acc, (size, c)| {
            acc.saturating_add(c.saturating_sub(1).saturating_mul((*size).max(0)))
        });

        Ok(LibrarySummary {
            library_path: self.root.to_string_lossy().into_owned(),
            total,
            unclassified,
            subjects,
            dup_wasted_bytes,
        })
    }

    pub fn list_files(&self, conn: &Connection) -> Result<Vec<FileRow>, String> {
        // One read transaction spans the flag keys, the full rows,
        // and the tags, so a listing never mixes rows from one
        // commit with tags from the next. The transaction is
        // dropped before the availability write-back below.
        let (keys, mut rows, mut tags_by_file) = {
            let tx = conn.unchecked_transaction().map_err(err_text)?;
            let keys = {
                let mut key_stmt = tx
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
                keys
            };
            let rows = {
                let mut stmt = tx
                    .prepare(
                        "SELECT f.id, f.original_name, f.stored_name, f.size_bytes, f.sha256, \
                 f.imported_at, f.subject_id, s.name, f.chapter, f.lesson, \
                 f.school_year, f.kind, f.note, f.available \
                 FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
                 ORDER BY f.imported_at DESC, f.id DESC",
                    )
                    .map_err(err_text)?;
                let rows = stmt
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
                rows
            };
            // One batched tag query for the whole listing, grouped
            // in memory, still inside the same read transaction.
            // Ordering by file id then tag name keeps each row's
            // tags in name order.
            let tags_by_file: HashMap<i64, Vec<String>> = {
                let mut tags_by_file: HashMap<i64, Vec<String>> = HashMap::new();
                let mut stmt = tx
                    .prepare(
                        "SELECT ft.file_id, t.name FROM tags t \
                         JOIN file_tags ft ON ft.tag_id = t.id \
                         ORDER BY ft.file_id, t.name",
                    )
                    .map_err(err_text)?;
                let tag_rows = stmt
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .map_err(err_text)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err_text)?;
                drop(stmt);
                for (file_id, tag) in tag_rows {
                    tags_by_file.entry(file_id).or_default().push(tag);
                }
                tags_by_file
            };
            (keys, rows, tags_by_file)
        };
        let issues = compute_issues(&keys);

        // Reconcile the availability flag against the files just
        // read: one stat per row, one short transaction for the
        // rows whose flag is stale. A name that is not one plain
        // component never reaches a path join.
        {
            let files_dir = self.root.join("files");
            let mut updates: Vec<(i64, bool)> = Vec::new();
            for row in rows.iter_mut() {
                let present = stored_file_available(&files_dir, &row.stored_name, row.size_bytes);
                if present != row.available {
                    row.available = present;
                    updates.push((row.id, present));
                }
            }
            if !updates.is_empty() {
                // Separate short IMMEDIATE transaction, after the
                // read transaction above has been dropped.
                immediate_write(conn, |c| {
                    for (id, present) in &updates {
                        c.execute(
                            "UPDATE files SET available = ?1 WHERE id = ?2 \
                             AND available <> ?1",
                            params![if *present { 1 } else { 0 }, id],
                        )
                        .map_err(err_text)?;
                    }
                    Ok(())
                })?;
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
    pub fn file_by_id(&self, conn: &Connection, file_id: i64) -> Result<Option<FileRow>, String> {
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
        let present = stored_file_available(&files_dir, &row.stored_name, row.size_bytes);
        if present != row.available {
            row.available = present;
            // Single conditional autocommit update for this row.
            conn.execute(
                "UPDATE files SET available = ?1 WHERE id = ?2 \
                 AND available <> ?1",
                params![if present { 1 } else { 0 }, row.id],
            )
            .map_err(err_text)?;
        }

        Ok(Some(row))
    }

    /// Replace one file's editable metadata in a single transaction.
    pub fn update_meta(&self, conn: &mut Connection, meta: &UpdateMeta) -> Result<FileRow, String> {
        // Bounds first: chapter/lesson are 1-based when present,
        // and every text field has a generous length cap. An
        // empty subject stays legitimate (it clears the subject,
        // leaving the file unclassified, as before); an empty or
        // unknown kind is refused by the resolve below.
        if meta.chapter.is_some_and(|c| c < 1) || meta.lesson.is_some_and(|l| l < 1) {
            return Err("شماره‌ی فصل و درس باید از ۱ به بالا باشد".to_string());
        }
        if meta.chapter.is_some_and(|c| c > MAX_CHAPTER_OR_LESSON)
            || meta.lesson.is_some_and(|l| l > MAX_CHAPTER_OR_LESSON)
        {
            return Err("شماره‌ی فصل و درس نباید از ۹۹۹ بیشتر باشد".to_string());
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
        if meta.tags.len() > MAX_TAGS || meta.tags.iter().any(|t| t.chars().count() > MAX_TAG_CHARS)
        {
            return Err("برچسب‌ها بیش از حد طولانی یا زیاد هستند".to_string());
        }
        // No kind in the edit means «leave the stored kind alone»: a
        // bulk edit sends only the fields it was asked to change, and
        // a file may legitimately have no kind. An explicit empty or
        // unknown value is still refused.
        let kind_override: Option<&'static str> = match meta.kind.as_deref() {
            None => None,
            Some(text) => {
                Some(db::resolve_kind(text).ok_or_else(|| "نوع فایل معتبر نیست".to_string())?)
            }
        };

        // One IMMEDIATE transaction spans the read of the row's
        // name and every write below, so no other connection's
        // commit can slip between the read and the update.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err_text)?;
        let (original_name, current_kind): (String, Option<String>) = tx
            .query_row(
                "SELECT original_name, kind FROM files WHERE id = ?1",
                params![meta.file_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| "فایل پیدا نشد".to_string())?;
        let kind = kind_override.map(str::to_string).or(current_kind);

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
        let files_dir = self.root.join("files");
        // Every file written while the seed runs is tracked: a
        // failure removes the temps and the files this attempt
        // moved, and the transaction rollback removes the rows, so
        // a failed seed leaves neither rows nor files behind and a
        // retry starts clean. Temp names are the importer's unique
        // ones, so a concurrent seed attempt cannot collide.
        let mut created: Vec<PathBuf> = Vec::new();
        let seeded = (|| -> Result<(), String> {
            // Write and flush the sample contents before taking the
            // write lock; slow file writes never hold other writers
            // out of the catalog. The IMMEDIATE transaction below
            // spans the emptiness check and the quick moves and row
            // inserts: a second seed attempt waits for the first to
            // commit, then sees a non-empty catalog and refuses
            // before writing anything.
            let mut prepared: Vec<(PathBuf, &SampleSpec)> = Vec::new();
            for spec in SAMPLE.iter() {
                let tmp_path = import_temp_path(&files_dir);
                created.push(tmp_path.clone());
                std::fs::write(&tmp_path, spec.content).map_err(err_text)?;
                sync_file_and_parent(&tmp_path)?;
                prepared.push((tmp_path, spec));
            }
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(err_text)?;
            let count: i64 = tx
                .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
                .map_err(err_text)?;
            if count > 0 {
                return Err(
                    "کتابخانه خالی نیست — کتابخانه‌ی نمونه فقط روی کتابخانه‌ی خالی ساخته می‌شود."
                        .to_string(),
                );
            }
            for (tmp_path, spec) in &prepared {
                let sha = sha256_hex(spec.content.as_bytes());
                let size = spec.content.len() as i64;

                let subject_id: Option<i64> = match spec.subject {
                    Some(name) => db::get_or_create(&tx, "subjects", name).map_err(err_text)?,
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
                // Never overwrite whatever is already at the target
                // (an orphan file, a blocking folder or link). The
                // target is not tracked for cleanup before the claim,
                // so the failure path below cannot remove it; only
                // files this seed attempt created are.
                if std::fs::symlink_metadata(&dest_path).is_ok() {
                    return Err("نام ذخیره‌شده‌ی مقصد از قبل وجود دارد".to_string());
                }
                // Claim the destination without overwriting, and
                // track it only once this attempt owns it.
                claim_move_no_overwrite(tmp_path, &dest_path)?;
                created.push(dest_path.clone());
                sync_file_and_parent(&dest_path)?;
                let updated = tx
                    .execute(
                        "UPDATE files SET stored_name = ?1 WHERE id = ?2 \
                         AND stored_name = ''",
                        params![stored_name, id],
                    )
                    .map_err(err_text)?;
                if updated != 1 {
                    return Err("ردیف فایل پیدا نشد".to_string());
                }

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
            db::log(&tx, "seed_sample", &format!("{} files", SAMPLE.len())).map_err(err_text)?;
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

        if dir_is_plain(&files_dir) && dir_is_plain(&meta_dir) {
            if let Ok(read) = std::fs::read_dir(&meta_dir) {
                for item in read.flatten() {
                    let path = item.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }
                    let Some(trash_name) =
                        path.file_stem().map(|s| s.to_string_lossy().into_owned())
                    else {
                        continue;
                    };
                    if trash_name.is_empty()
                        || !is_plain_stored_name(&trash_name)
                        || !seen.insert(trash_name.clone())
                    {
                        // Only names the purge path accepts are
                        // surfaced, so every listed entry is purgeable.
                        continue;
                    }
                    let parsed = read_text_capped(&path, MAX_SIDECAR_BYTES)
                        .ok()
                        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
                    let Some(v) = parsed else {
                        // Corrupt or unreadable sidecar: surface the
                        // entry from the file name alone.
                        let size_bytes = if is_plain_stored_name(&trash_name) {
                            std::fs::symlink_metadata(trash_dir.join(&trash_name))
                                .map(|md| {
                                    if md.is_file() && !md.file_type().is_symlink() {
                                        md.len() as i64
                                    } else {
                                        0
                                    }
                                })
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
                        if let Ok(md) = std::fs::symlink_metadata(trash_dir.join(&trash_name)) {
                            if md.is_file() && !md.file_type().is_symlink() {
                                size_bytes = md.len() as i64;
                            }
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
        }

        // Trash files with no sidecar (or with the sidecar folder
        // gone entirely) still list, so they can be purged.
        if dir_is_plain(&files_dir) && dir_is_plain(&trash_dir) {
            if let Ok(read) = std::fs::read_dir(&trash_dir) {
                for item in read.flatten() {
                    let name = item.file_name().to_string_lossy().into_owned();
                    if name.is_empty() || !is_plain_stored_name(&name) || !seen.insert(name.clone())
                    {
                        continue;
                    }
                    let is_file = std::fs::symlink_metadata(item.path())
                        .map(|md| md.is_file() && !md.file_type().is_symlink())
                        .unwrap_or(false);
                    if !is_file {
                        continue;
                    }
                    let size_bytes = std::fs::symlink_metadata(item.path())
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
    pub existing_id: Option<i64>,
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

/// Placeholder-begin step of a restore: allocate the next id and
/// commit the placeholder row (empty stored name) for `item`. The
/// stamp written here is the allocation time, never the sidecar's
/// original import stamp: a placeholder sweep in another process
/// judges a live row by this stamp, so a sidecar stamp from long
/// ago (or one that does not parse at all) must not be able to
/// make a live row look abandoned. The original stamp is written
/// back by `finish_restore_placeholder` once the file is in place,
/// so a finished restore carries exactly the sidecar's values.
fn insert_restore_placeholder(
    conn: &mut Connection,
    item: &PendingRestore,
    id_floor: &mut i64,
) -> Result<i64, String> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err_text)?;
    let subject_id: Option<i64> = match &item.subject {
        Some(subject) if !subject.trim().is_empty() => {
            db::get_or_create(&tx, "subjects", subject).map_err(err_text)?
        }
        _ => None,
    };
    let db_max: i64 = tx
        .query_row("SELECT COALESCE(MAX(id), 0) FROM files", [], |r| r.get(0))
        .map_err(err_text)?;
    let Some(id) = db_max.max(*id_floor).checked_add(1) else {
        return Err("شناسه‌ی فایل بعدی در دسترس نیست".to_string());
    };
    *id_floor = id;
    tx.execute(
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
            now_iso(),
            subject_id,
            item.chapter,
            item.lesson,
            item.school_year,
            item.kind,
            item.note,
        ],
    )
    .map_err(err_text)?;
    tx.commit().map_err(err_text)?;
    Ok(id)
}

/// Placeholder-finish step of a restore: name the placed file on
/// its placeholder row, write back the sidecar's original import
/// stamp, attach its tags, and log the restore in one transaction.
/// Conditional on the empty stored name, so it can only ever finish
/// the placeholder this attempt inserted.
fn finish_restore_placeholder(
    conn: &mut Connection,
    id: i64,
    stored_name: &str,
    imported_at: &str,
    original_name: &str,
    tags: &[String],
) -> Result<usize, String> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err_text)?;
    let updated = tx
        .execute(
            "UPDATE files SET stored_name = ?1, available = 1, imported_at = ?3 \
             WHERE id = ?2 AND stored_name = ''",
            params![stored_name, id, imported_at],
        )
        .map_err(err_text)?;
    if updated == 1 {
        for tag in tags {
            if let Some(tag_id) = db::get_or_create(&tx, "tags", tag).map_err(err_text)? {
                tx.execute(
                    "INSERT OR IGNORE INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
                    params![id, tag_id],
                )
                .map_err(err_text)?;
            }
        }
        db::log(&tx, "restore", &format!("{original_name} (id={id})")).map_err(err_text)?;
    }
    tx.commit().map_err(err_text)?;
    Ok(updated)
}

/// Destination names for a restored file: its original stored name,
/// then `{stem}~1{ext}`, `{stem}~2{ext}`, … so a name collision
/// keeps the original stem instead of inventing a different name.
fn restore_dest_candidates(base: &str) -> Vec<String> {
    let (stem, ext) = match base.rfind('.') {
        Some(dot) if dot > 0 => (&base[..dot], &base[dot..]),
        _ => (base, ""),
    };
    let mut out = Vec::with_capacity(65);
    out.push(base.to_string());
    for n in 1..=64 {
        out.push(format!("{stem}~{n}{ext}"));
    }
    out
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

/// Run `work` inside one IMMEDIATE transaction on a shared
/// connection. The transaction starts with an explicit
/// `BEGIN IMMEDIATE` instead of a deferred read transaction that
/// later upgrades to a write, so a read snapshot taken just before
/// cannot turn the first write into a snapshot-busy failure when
/// another connection committed in between. Autocommit is restored
/// by the matching COMMIT or ROLLBACK on every path.
fn immediate_write<T>(
    conn: &Connection,
    work: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    conn.execute_batch("BEGIN IMMEDIATE").map_err(err_text)?;
    match work(conn) {
        Ok(value) => {
            conn.execute_batch("COMMIT").map_err(err_text)?;
            Ok(value)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Flush a file and its parent directory to storage, for use just
/// before the catalog update that vouches for the file. The file
/// sync is reported; the directory sync is best effort, because
/// some platforms and filesystems do not support syncing a
/// directory handle at all.
pub(crate) fn sync_file_and_parent(path: &Path) -> Result<(), String> {
    {
        // On Windows read-only handles refuse `FlushFileBuffers`, so
        // sync through a write handle; a read-only attribute on the
        // file is lifted only for the sync and put back afterwards.
        #[cfg(windows)]
        {
            let metadata = std::fs::metadata(path).map_err(err_text)?;
            let was_readonly = metadata.permissions().readonly();
            if was_readonly {
                let mut writable = metadata.permissions();
                writable.set_readonly(false);
                std::fs::set_permissions(path, writable).map_err(err_text)?;
            }
            let synced = std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .and_then(|file| file.sync_all())
                .map_err(err_text);
            if was_readonly {
                if let Ok(metadata) = std::fs::metadata(path) {
                    let mut readonly = metadata.permissions();
                    readonly.set_readonly(true);
                    let _ = std::fs::set_permissions(path, readonly);
                }
            }
            synced?;
        }
        #[cfg(not(windows))]
        {
            let file = std::fs::File::open(path).map_err(err_text)?;
            file.sync_all().map_err(err_text)?;
        }
    }
    if let Some(parent) = path.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

/// Flush a directory entry change where the platform lets a directory
/// be opened as a file; platforms that refuse directory handles skip
/// this step instead of failing an already completed operation.
fn sync_dir(path: &Path) -> Result<(), String> {
    match std::fs::File::open(path) {
        Ok(dir) => dir.sync_all().map_err(err_text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Ok(()),
    }
}

/// Move `src` to `dest` claiming the destination without ever
/// overwriting what is already there. A hard link claims the name
/// first (it refuses an occupied destination on every platform),
/// then the source link is removed; an interruption between the
/// two leaves the content reachable from both names instead of
/// destroying either. Where hard links are unsupported, the
/// fallback checks the destination is absent and renames; a race
/// in that narrow window can still refuse on platforms whose
/// rename refuses an occupied target.
pub(crate) fn claim_move_no_overwrite(src: &Path, dest: &Path) -> Result<(), String> {
    match std::fs::hard_link(src, dest) {
        Ok(()) => match std::fs::remove_file(src) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(dest);
                Err(err_text(e))
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(err_text(e)),
        Err(e) => {
            if std::fs::symlink_metadata(dest).is_ok() {
                return Err(err_text(e));
            }
            std::fs::rename(src, dest).map_err(err_text)
        }
    }
}

/// Write a trash sidecar so a reader only ever sees the whole file
/// or nothing: the text goes to a unique temporary name in the
/// same folder, is synced, and is then claimed at the final name
/// without overwriting. The temporary file is removed on every
/// failure path, so a refused write leaves no partial sidecar.
fn write_sidecar_atomic_claim(dest: &Path, text: &str) -> Result<(), String> {
    let dir = dest
        .parent()
        .ok_or_else(|| err_text("نام شناسنامه نامعتبر است"))?;
    let tmp_path = import_temp_path(dir);
    if let Err(e) = std::fs::write(&tmp_path, text) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err_text(e));
    }
    if let Err(e) = sync_file_and_parent(&tmp_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    match claim_move_no_overwrite(&tmp_path, dest) {
        Ok(()) => match sync_file_and_parent(dest) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(dest);
                Err(e)
            }
        },
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

/// Executable and script extensions refused at import, matching
/// the blocklist applied to LAN uploads and package members.
/// A refused name is reported in `ImportReport.failed`, the same
/// place package members land.
const BLOCKED_IMPORT_EXTS: &[&str] = &[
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
    files_dir.join(format!(".imp_tmp_{}-{counter}-{nanos}", std::process::id()))
}

/// Extension for a generated stored name. Only a plain
/// alphanumeric suffix survives, so a crafted original name
/// cannot smuggle path separators into the stored name.
fn sanitized_import_extension(original_name: &str) -> String {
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

/// Highest numeric prefix among every entry in `files_dir`,
/// regular files and directories alike. A plain
/// `INTEGER PRIMARY KEY` reuses the largest deleted id, so a file
/// left behind without a catalog row (an orphan) can share its
/// `{id:06}` prefix with the next allocation; basing the next id
/// on this scan keeps generated names clear of every file already
/// on disk. A directory at a generated name blocks that name just
/// as surely as a file does, so directories advance the scan too:
/// one blocking directory must not wedge every later import with
/// the same extension. A digit run too long for an `i64` parses
/// to None and is ignored, which is safe because no formatted
/// `{id:06}` name can ever equal it.
fn highest_file_prefix(files_dir: &Path) -> i64 {
    let Ok(read) = std::fs::read_dir(files_dir) else {
        return 0;
    };
    let mut highest = 0i64;
    for entry in read.flatten() {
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
    db_max
        .max(highest_file_prefix(files_dir))
        .checked_add(1)
        .ok_or_else(|| "شناسه‌ی فایل بعدی در دسترس نیست".to_string())
}

/// True when `child` is `parent` or sits below it, component-wise
/// on lexical absolute paths (case-insensitive on Windows).
fn path_within_or_equal(child: &Path, parent: &Path) -> bool {
    let child = absolute_lexical(child);
    let parent = absolute_lexical(parent);
    if cfg!(windows) {
        let c: Vec<String> = child
            .components()
            .map(|p| p.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let p: Vec<String> = parent
            .components()
            .map(|p| p.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        c.len() >= p.len() && c[..p.len()] == p[..]
    } else {
        child.starts_with(parent)
    }
}

/// True when `path` resolves inside the library's own `files/` store
/// or is one of the catalog/config files at its root. Picking the
/// library folder (or its parent) must never ingest the catalog or
/// the library's own stored files as import material.
fn is_library_internal(root: &Path, path: &Path) -> bool {
    const ROOT_INTERNALS: &[&str] = &[
        "catalog.db",
        "catalog.db-wal",
        "catalog.db-shm",
        "catalog.db-journal",
        "settings.json",
        "feedback.jsonl",
        "feedback_pending.json",
        "feedback_draft.json",
        "error.log",
    ];
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| absolute_lexical(p));
    let files_dir = canonical(&root.join("files"));
    let path = canonical(path);
    if path_within_or_equal(&path, &files_dir) {
        return true;
    }
    let root = canonical(root);
    path.parent() == Some(root.as_path())
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| ROOT_INTERNALS.contains(&name))
}

/// Expand picker paths (files and/or folders) into a flat file
/// list plus the paths that produced nothing. Folders walk
/// recursively, sorted by name, within depth and count bounds;
/// dotfiles and dot-directories found while walking are skipped
/// by design and reported. A dotfile picked directly at the top
/// level imports like any other picked file. Symlinked folders
/// are never followed (a link cycle must not loop); a symlink to a
/// file imports as its content. The library's own `files/` store
/// and root catalog files are pruned from folder walks and refused
/// as picked files. Skipped paths are reported, never dropped
/// silently.
fn collect_import_files(paths: &[String], root: &Path) -> (Vec<PathBuf>, Vec<String>) {
    // Bounds for one picker expansion: a folder picked by mistake
    // must not walk without limit. Overflow past either bound is
    // reported in the skipped list, never dropped silently.
    const MAX_WALK_DEPTH: usize = 32;
    const MAX_COLLECTED_FILES: usize = 10_000;
    fn walk(
        dir: &Path,
        root: &Path,
        out: &mut Vec<PathBuf>,
        skipped: &mut Vec<String>,
        depth: usize,
        overflow_reported: &mut bool,
    ) {
        if is_library_internal(root, dir) {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            skipped.push(dir.to_string_lossy().into_owned());
            return;
        };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs: Vec<PathBuf> = Vec::new();
        for entry in &entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_library_internal(root, &path) {
                continue;
            }
            if name.starts_with('.') {
                // Dotfiles and dot-directories found while walking
                // are skipped by design and reported, each one.
                skipped.push(path.to_string_lossy().into_owned());
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => {
                    skipped.push(path.to_string_lossy().into_owned());
                    continue;
                }
            };
            if file_type.is_symlink() {
                if path.is_dir() || !path.is_file() {
                    skipped.push(path.to_string_lossy().into_owned());
                } else if out.len() >= MAX_COLLECTED_FILES {
                    if !*overflow_reported {
                        *overflow_reported = true;
                        skipped.push(path.to_string_lossy().into_owned());
                    }
                } else {
                    out.push(path);
                }
            } else if file_type.is_file() {
                if out.len() >= MAX_COLLECTED_FILES {
                    if !*overflow_reported {
                        *overflow_reported = true;
                        skipped.push(path.to_string_lossy().into_owned());
                    }
                } else {
                    out.push(path);
                }
            } else if file_type.is_dir() {
                subdirs.push(path);
            }
        }
        for path in &subdirs {
            if depth + 1 > MAX_WALK_DEPTH {
                skipped.push(path.to_string_lossy().into_owned());
            } else {
                walk(path, root, out, skipped, depth + 1, overflow_reported);
            }
        }
    }

    let mut out = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut overflow_reported = false;
    for p in paths {
        let path = PathBuf::from(p);
        if is_library_internal(root, &path) {
            skipped.push(p.clone());
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(md) if md.file_type().is_symlink() => {
                if path.is_dir() || !path.is_file() {
                    skipped.push(path.to_string_lossy().into_owned());
                } else {
                    out.push(path);
                }
            }
            Ok(md) if md.is_dir() => walk(
                &path,
                root,
                &mut out,
                &mut skipped,
                0,
                &mut overflow_reported,
            ),
            Ok(md) if md.is_file() => out.push(path),
            _ => skipped.push(p.clone()),
        }
    }
    (out, skipped)
}

/// True when any directory entry — including a broken symbolic
/// link — occupies `name` inside `dir`. `symlink_metadata`
/// reports the entry itself, so a dangling link counts as taken
/// exactly like a file does.
fn dir_entry_occupied(dir: &Path, name: &str) -> bool {
    std::fs::symlink_metadata(dir.join(name)).is_ok()
}

/// A free trash filename for `stored_name` (`000001.pdf`, then
/// `000001~1.pdf`, `000001~2.pdf`, …). A candidate is free only
/// when it is not claimed earlier in the same batch (two rows
/// can share a stored name in a hand-edited catalog) and when
/// neither the trash folder nor the sidecar folder holds an
/// entry for it; every candidate is rechecked against the disk
/// on every round, never against a stale snapshot.
fn trash_candidate_name_avoiding(
    stored_name: &str,
    trash_files: &Path,
    trash_meta: &Path,
    claimed: &HashSet<String>,
) -> String {
    let (stem, ext) = match stored_name.rfind('.') {
        Some(dot) if dot > 0 => (&stored_name[..dot], &stored_name[dot..]),
        _ => (stored_name, ""),
    };
    let mut candidate = stored_name.to_string();
    let mut n = 1;
    loop {
        if !claimed.contains(&candidate)
            && !dir_entry_occupied(trash_files, &candidate)
            && !dir_entry_occupied(trash_meta, &format!("{candidate}.json"))
        {
            return candidate;
        }
        candidate = format!("{stem}~{n}{ext}");
        n += 1;
    }
}

impl Library {
    /// Import picker paths into the library: copy in → verify size →
    /// hash → duplicate-skip → store under a generated name → insert.
    ///
    /// The subject is NEVER stored here (classification-first): rows land
    /// with `subject_id = NULL` and the filename suggestion travels back
    /// in the report as pre-fill for the review dialog. Filename
    /// chapter/lesson/kind hints stay suggestions too — only explicit
    /// metadata and content-confident fields are stored. One bad file
    /// never stops the batch.
    pub fn import_paths(
        &self,
        conn: &mut Connection,
        paths: &[String],
        school_year: Option<String>,
        detect: bool,
        keep_duplicate: bool,
    ) -> Result<ImportReport, String> {
        self.import_paths_gated(conn, paths, school_year, detect, keep_duplicate, None)
    }

    /// Import with an optional commit gate. Per file, a permit
    /// is held across the decision transaction's commit and
    /// again across the claim rename that follows it. When the
    /// gate refuses at either point, the temp copy and any
    /// placeholder row this attempt inserted are removed, the
    /// file is reported as failed with no skip-log entry, and
    /// every remaining file fails the same way without touching
    /// the disk: a dead gate stays dead for the rest of the run.
    pub fn import_paths_gated(
        &self,
        conn: &mut Connection,
        paths: &[String],
        school_year: Option<String>,
        detect_from_content: bool,
        keep_duplicate: bool,
        gate: Option<&dyn CommitGate>,
    ) -> Result<ImportReport, String> {
        let (sources, skipped_paths) = collect_import_files(paths, &self.root);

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
        // Only an explicitly supplied school year is stamped:
        // desktop import passes the frontend's Jalali label, while
        // LAN uploads and tool imports leave it blank.
        let stamp_year = school_year
            .as_deref()
            .map(|s| super::normalize::strip_controls(s, false))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().count() <= MAX_SCHOOL_YEAR_CHARS);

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
        // files belonging to the same import attempt. The disk
        // prefix scan runs once per import run: the floor below
        // advances with every allocation in this run, and the
        // catalog maximum is still read inside each transaction.
        let mut id_floor = highest_file_prefix(&files_dir);
        let mut gate_dead = false;
        for src in &sources {
            let Some(file_name_os) = src.file_name() else {
                report
                    .skipped_paths
                    .push(src.to_string_lossy().into_owned());
                continue;
            };
            let original_name = file_name_os.to_string_lossy().into_owned();
            if is_library_internal(&self.root, src) {
                report
                    .skipped_paths
                    .push(src.to_string_lossy().into_owned());
                continue;
            }
            if gate_dead {
                report.failed.push(original_name);
                continue;
            }
            if has_blocked_import_extension(&original_name) {
                report.failed.push(original_name);
                continue;
            }
            let tmp_path = import_temp_path(&files_dir);

            // The copy is verified against the source around it:
            // stat before, stat and hash after. A source that
            // changed while it was being copied fails this file
            // instead of importing a mixture of two contents
            // under the original name.
            let src_before = match std::fs::metadata(src) {
                Ok(m) => m,
                Err(_) => {
                    report.failed.push(original_name);
                    continue;
                }
            };
            let src_changed = |before: &std::fs::Metadata| -> bool {
                match std::fs::metadata(src) {
                    Ok(now) => {
                        now.len() != before.len() || now.modified().ok() != before.modified().ok()
                    }
                    Err(_) => true,
                }
            };
            if std::fs::copy(src, &tmp_path).is_err() {
                let _ = std::fs::remove_file(&tmp_path);
                report.failed.push(original_name);
                continue;
            }
            let tmp_len = std::fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
            if src_changed(&src_before) || src_before.len() != tmp_len {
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
            if src_changed(&src_before) || hash_file(src).ok().as_deref() != Some(sha.as_str()) {
                let _ = std::fs::remove_file(&tmp_path);
                report.failed.push(original_name);
                continue;
            }
            if sync_file_and_parent(&tmp_path).is_err() {
                let _ = std::fs::remove_file(&tmp_path);
                report.failed.push(original_name);
                continue;
            }

            // Filename hints are suggestions for the review dialog
            // only. Only content-confident detections are stored at
            // import (classification-first, like the Python importer).
            let stem = super::suggest::stem_of(&original_name);
            let base_suggestion = super::suggest::suggest_from_filename(stem, &active, &learned);
            let mut stored_chapter = None;
            let mut stored_lesson = None;
            let mut stored_kind = None;
            let mut suggestion_chapter = base_suggestion.chapter;
            let mut suggestion_lesson = base_suggestion.lesson;
            let mut suggestion_kind = base_suggestion.kind.clone();
            let mut suggestion_subject = base_suggestion.subject.clone();
            let mut suggestion_confidence: Option<String> = None;
            let mut suggestion_source: Option<String> = None;
            if detect_from_content {
                // Content evidence (opt-in): confident text chapter/
                // lesson/kind are stored; lower-confidence values
                // still travel as review pre-fill. The subject only
                // ever travels as a review suggestion. Sample the
                // hashed temp copy, not the live source.
                let sample = super::detect::sample_text_named(&tmp_path, &original_name);
                let det = super::detect::detect(&sample, stem, &active);
                if let Some(dc) = det.chapter {
                    suggestion_chapter = Some(dc);
                    if det.field_confidence.get("chapter").copied().unwrap_or(0.0) >= 0.75 {
                        stored_chapter = Some(dc);
                    }
                }
                if let Some(dl) = det.lesson {
                    suggestion_lesson = Some(dl);
                    if det.field_confidence.get("lesson").copied().unwrap_or(0.0) >= 0.75 {
                        stored_lesson = Some(dl);
                    }
                }
                if let Some(dk) = &det.kind {
                    suggestion_kind = Some(dk.clone());
                    if det.field_confidence.get("kind").copied().unwrap_or(0.0) >= 0.65 {
                        stored_kind = Some(dk.clone());
                    }
                }
                if let Some(ds) = &det.subject {
                    suggestion_subject = Some(ds.clone());
                }
                if det.source != "none" {
                    suggestion_source = Some(det.source.clone());
                    suggestion_confidence = Some(
                        super::detect::confidence_band(
                            det.field_confidence.get("subject").copied().unwrap_or(0.0),
                        )
                        .to_string(),
                    );
                }
            }

            // Hold a gate permit across the decision transaction
            // below and its commit. A refusal aborts this file
            // before anything was decided or logged, and every
            // later file fails at the loop head without disk work.
            let _permit_decision: Option<Box<dyn Send + '_>> = match gate {
                None => None,
                Some(gate) => match gate.hold() {
                    Some(permit) => Some(permit),
                    None => {
                        gate_dead = true;
                        let _ = std::fs::remove_file(&tmp_path);
                        report.failed.push(original_name);
                        continue;
                    }
                },
            };

            // Short allocating transaction: duplicate decision
            // plus, for a new file, the placeholder row whose
            // real id names the stored file. A present duplicate
            // wins as a skip; when every matching row is missing
            // on disk, the first plainly-named one is a repair
            // target instead of a skip.
            enum ImportDecision {
                Skip {
                    duplicate_of: String,
                    existing_id: i64,
                },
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
                Inserted(i64),
            }
            let decision = (|| -> Result<ImportDecision, String> {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(err_text)?;
                let mut stmt = tx
                    .prepare(
                        "SELECT f.id, f.stored_name, f.original_name, s.name, f.chapter, \
                         f.lesson, f.kind, f.size_bytes FROM files f \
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
                            r.get::<_, i64>(7)?,
                        ))
                    })
                    .map_err(err_text)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err_text)?;
                drop(stmt);
                let mut duplicate: Option<(i64, String)> = None;
                let mut repair_target: Option<RepairTarget> = None;
                for (rid, rstored, rorig, rsubject, rchapter, rlesson, rkind, rsize) in
                    &existing_rows
                {
                    if rstored.is_empty() {
                        // A placeholder row with this hash is a
                        // claim another attempt is still placing:
                        // it counts as a duplicate in flight, so
                        // no second copy is inserted beside it
                        // unless duplicates were asked for.
                        if !keep_duplicate {
                            duplicate = Some((*rid, rorig.clone()));
                            break;
                        }
                        continue;
                    }
                    if !is_plain_stored_name(rstored) {
                        continue;
                    }
                    if stored_bytes_match(&files_dir, rstored, *rsize, &sha) {
                        duplicate = Some((*rid, rorig.clone()));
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
                if let Some((existing_id, duplicate_of)) = duplicate {
                    if !keep_duplicate {
                        tx.execute(
                            "INSERT INTO import_skips(ts, sha256, size_bytes, original_name) \
                             VALUES (?1, ?2, ?3, ?4)",
                            params![now_iso(), sha, tmp_len as i64, original_name],
                        )
                        .map_err(err_text)?;
                        tx.commit().map_err(err_text)?;
                        return Ok(ImportDecision::Skip {
                            existing_id,
                            duplicate_of,
                        });
                    }
                } else if let Some(target) = repair_target {
                    tx.commit().map_err(err_text)?;
                    return Ok(ImportDecision::Repair {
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
                // Explicit id above both the catalog maximum and
                // every numeric prefix seen on disk (the floor
                // scanned once for this run, advanced by each
                // allocation): SQLite alone may reuse a deleted
                // id whose orphan file is still sitting at the
                // generated stored name.
                let db_max: i64 = tx
                    .query_row("SELECT COALESCE(MAX(id), 0) FROM files", [], |r| r.get(0))
                    .map_err(err_text)?;
                let id = db_max
                    .max(id_floor)
                    .checked_add(1)
                    .ok_or_else(|| "شناسه‌ی فایل بعدی در دسترس نیست".to_string())?;
                id_floor = id;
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
                ImportDecision::Skip {
                    duplicate_of,
                    existing_id,
                } => {
                    let _ = std::fs::remove_file(&tmp_path);
                    report.skipped.push(SkippedDuplicate {
                        name: original_name,
                        duplicate_of,
                        existing_id: Some(existing_id),
                    });
                }
                ImportDecision::Repair {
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
                    // Hold a fresh permit across the claim rename.
                    let _permit_claim: Option<Box<dyn Send + '_>> = match gate {
                        None => None,
                        Some(gate) => match gate.hold() {
                            Some(permit) => Some(permit),
                            None => {
                                gate_dead = true;
                                let _ = std::fs::remove_file(&tmp_path);
                                report.failed.push(original_name);
                                continue;
                            }
                        },
                    };
                    // Replace only corrupt bytes at the stored path;
                    // if another writer already healed it to the
                    // catalogued bytes, this file is a duplicate.
                    match heal_corrupt_stored(&tmp_path, &dest, size_bytes, &sha) {
                        Ok(true) => {}
                        Ok(false) => {
                            let _ = std::fs::remove_file(&tmp_path);
                            report.skipped.push(SkippedDuplicate {
                                name: original_name,
                                duplicate_of: repair_original_name,
                                existing_id: Some(id),
                            });
                            continue;
                        }
                        Err(_) => {
                            let _ = std::fs::remove_file(&tmp_path);
                            report.failed.push(original_name);
                            continue;
                        }
                    }
                    if sync_file_and_parent(&dest).is_err() {
                        let _ = std::fs::remove_file(&dest);
                        report.failed.push(original_name);
                        continue;
                    }
                    match conn.execute(
                        "UPDATE files SET available = 1 WHERE id = ?1 \
                         AND stored_name = ?2",
                        params![id, stored_name],
                    ) {
                        Ok(1) => {}
                        _ => {
                            let _ = std::fs::remove_file(&dest);
                            report.failed.push(original_name);
                            continue;
                        }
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
                    let stored_name =
                        format!("{id:06}{}", sanitized_import_extension(&original_name));
                    let dest = files_dir.join(&stored_name);
                    // Hold a fresh permit across the claim rename;
                    // a refusal removes the temp copy and this
                    // attempt's placeholder row, with no skip log.
                    let _permit_claim: Option<Box<dyn Send + '_>> = match gate {
                        None => None,
                        Some(gate) => match gate.hold() {
                            Some(permit) => Some(permit),
                            None => {
                                gate_dead = true;
                                let _ = std::fs::remove_file(&tmp_path);
                                let _ = conn.execute(
                                    "DELETE FROM files WHERE id = ?1 AND stored_name = ''",
                                    params![id],
                                );
                                report.failed.push(original_name);
                                continue;
                            }
                        },
                    };
                    // Claim the generated name without overwriting:
                    // a file that appeared at the target after the
                    // id was allocated stays untouched, and only
                    // this attempt's temp file and placeholder row
                    // are removed. The placeholder delete is
                    // conditional on the empty stored name, so it
                    // can never remove a row that moved on.
                    if claim_move_no_overwrite(&tmp_path, &dest).is_err() {
                        let _ = std::fs::remove_file(&tmp_path);
                        let _ = conn.execute(
                            "DELETE FROM files WHERE id = ?1 AND stored_name = ''",
                            params![id],
                        );
                        report.failed.push(original_name);
                        continue;
                    }
                    if sync_file_and_parent(&dest).is_err() {
                        let _ = std::fs::remove_file(&dest);
                        let _ = conn.execute(
                            "DELETE FROM files WHERE id = ?1 AND stored_name = ''",
                            params![id],
                        );
                        report.failed.push(original_name);
                        continue;
                    }
                    match conn.execute(
                        "UPDATE files SET stored_name = ?1, available = 1 \
                         WHERE id = ?2 AND stored_name = ''",
                        params![stored_name, id],
                    ) {
                        Ok(1) => {}
                        _ => {
                            let _ = std::fs::remove_file(&dest);
                            let _ = conn.execute(
                                "DELETE FROM files WHERE id = ?1 AND stored_name = ''",
                                params![id],
                            );
                            report.failed.push(original_name);
                            continue;
                        }
                    }
                    report.imported.push(ImportSuggestion {
                        file_id: id,
                        subject: suggestion_subject,
                        chapter: suggestion_chapter,
                        lesson: suggestion_lesson,
                        kind: suggestion_kind,
                        tags: Vec::new(),
                        subject_confidence: suggestion_confidence,
                        source: suggestion_source,
                    });
                }
            }
        }

        // Best-effort: every file above already landed, so a
        // failed log write must not reclassify a completed import
        // as an error.
        let _ = db::log(conn, "import", &format!("{} files", report.imported.len()));
        Ok(report)
    }

    /// Move files to the trash (physical move + metadata sidecar),
    /// mirroring the Python app's `.trash` / `.trash_meta` layout.
    pub fn delete_files(&self, conn: &mut Connection, ids: &[i64]) -> Result<BatchOutcome, String> {
        if ids.is_empty() {
            return Ok(BatchOutcome::default());
        }
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");
        ensure_dir_not_symlink(&files_dir)?;
        ensure_dir_not_symlink(&trash_dir)?;
        ensure_dir_not_symlink(&meta_dir)?;
        std::fs::create_dir_all(&trash_dir).map_err(err_text)?;
        std::fs::create_dir_all(&meta_dir).map_err(err_text)?;
        ensure_dir_not_symlink(&trash_dir)?;
        ensure_dir_not_symlink(&meta_dir)?;

        struct PendingDelete {
            id: i64,
            display_name: String,
            stored_name: String,
            name_norm: String,
            original_name: String,
            size_bytes: i64,
            sha256: String,
            imported_at: String,
            subject_id: Option<i64>,
            teacher_id: Option<i64>,
            chapter: Option<i64>,
            lesson: Option<i64>,
            school_year: Option<String>,
            kind: Option<String>,
            note: Option<String>,
            tags: Vec<String>,
            available: i64,
            src_path: PathBuf,
            trash_path: PathBuf,
            sidecar_path: PathBuf,
            sidecar_text: String,
            movable: bool,
            sidecar_written: bool,
        }
        let mut pending: Vec<PendingDelete> = Vec::new();
        let mut failed: Vec<BatchFailure> = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();
        let mut claimed_trash: HashSet<String> = HashSet::new();

        // Phase 1: read and validate everything, then claim
        // (remove) the matching rows inside one IMMEDIATE
        // transaction before any file moves. A stored name that is
        // not one plain component refuses the whole call here,
        // while nothing has moved yet. A stored entry that is not a
        // regular file (a directory or symbolic link) fails that
        // item and leaves its row alone. Duplicate ids are
        // processed once.
        {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(err_text)?;
            for id in ids {
                if !seen_ids.insert(*id) {
                    continue;
                }
                let row = tx
                    .query_row(
                        "SELECT stored_name, original_name, name_norm, size_bytes, sha256, imported_at, subject_id, teacher_id, chapter, lesson, school_year, kind, note, available FROM files WHERE id = ?1",
                        params![id],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, i64>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, Option<i64>>(6)?,
                                r.get::<_, Option<i64>>(7)?,
                                r.get::<_, Option<i64>>(8)?,
                                r.get::<_, Option<i64>>(9)?,
                                r.get::<_, Option<String>>(10)?,
                                r.get::<_, Option<String>>(11)?,
                                r.get::<_, Option<String>>(12)?,
                                r.get::<_, i64>(13)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(err_text)?;
                let Some((
                    stored_name,
                    original_name,
                    name_norm,
                    size_bytes,
                    sha256,
                    imported_at,
                    subject_id,
                    teacher_id,
                    chapter,
                    lesson,
                    school_year,
                    kind,
                    note,
                    available,
                )) = row
                else {
                    failed.push(BatchFailure {
                        name: format!("#{id}"),
                        message: "فایل پیدا نشد".to_string(),
                    });
                    continue;
                };
                if !is_plain_stored_name(&stored_name) {
                    return Err(format!("نام ذخیره‌شده نامعتبر است: {original_name}"));
                }

                let src_path = files_dir.join(&stored_name);
                let movable = match std::fs::symlink_metadata(&src_path) {
                    Ok(md) if md.is_file() && !md.file_type().is_symlink() => true,
                    Ok(_) => {
                        failed.push(BatchFailure {
                            name: original_name.clone(),
                            message: "فایل ذخیره‌شده فایل معمولی نیست".to_string(),
                        });
                        continue;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => {
                        failed.push(BatchFailure {
                            name: original_name.clone(),
                            message: err_text(e),
                        });
                        continue;
                    }
                };

                let subject_name: Option<String> = match subject_id {
                    Some(sid) => tx
                        .query_row(
                            "SELECT name FROM subjects WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(err_text)?,
                    None => None,
                };
                let tags: Vec<String> = {
                    let mut stmt = tx
                        .prepare(
                            "SELECT t.name FROM tags t JOIN file_tags ft ON ft.tag_id = t.id WHERE ft.file_id = ?1 ORDER BY t.name",
                        )
                        .map_err(err_text)?;
                    let collected = stmt
                        .query_map(params![id], |r| r.get::<_, String>(0))
                        .map_err(err_text)?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(err_text)?;
                    collected
                };

                let trash_name = trash_candidate_name_avoiding(
                    &stored_name,
                    &trash_dir,
                    &meta_dir,
                    &claimed_trash,
                );
                claimed_trash.insert(trash_name.clone());

                let sidecar = serde_json::json!({
                    "trash_name": trash_name,
                    "stored_name": stored_name,
                    "original_name": original_name,
                    "size_bytes": size_bytes,
                    "size": size_bytes,
                    "subject": subject_name,
                    "subject_name": subject_name,
                    "subject_id": subject_id,
                    "sha256": sha256,
                    "chapter": chapter,
                    "lesson": lesson,
                    "school_year": school_year,
                    "kind": kind,
                    "note": note.clone().unwrap_or_default(),
                    "tags": tags,
                    "imported_at": imported_at,
                    "deleted_at": now_iso(),
                    "state": "deleting",
                });
                let sidecar_text = serde_json::to_string_pretty(&sidecar).map_err(err_text)?;

                // The row is claimed in this transaction; a concurrent
                // delete or metadata edit either commits before it
                // (and is read above) or waits until after it.
                let removed = tx
                    .execute(
                        "DELETE FROM files WHERE id = ?1 AND stored_name = ?2",
                        params![id, stored_name],
                    )
                    .map_err(err_text)?;
                if removed != 1 {
                    failed.push(BatchFailure {
                        name: original_name,
                        message: "رکورد پرونده هم‌زمان تغییر کرده است".to_string(),
                    });
                    continue;
                }
                pending.push(PendingDelete {
                    id: *id,
                    display_name: original_name.clone(),
                    stored_name: stored_name.clone(),
                    name_norm,
                    original_name,
                    size_bytes,
                    sha256,
                    imported_at,
                    subject_id,
                    teacher_id,
                    chapter,
                    lesson,
                    school_year,
                    kind,
                    note,
                    tags,
                    available,
                    src_path,
                    trash_path: trash_dir.join(&trash_name),
                    sidecar_path: meta_dir.join(format!("{trash_name}.json")),
                    sidecar_text,
                    movable,
                    sidecar_written: false,
                });
            }
            tx.commit().map_err(err_text)?;
        }

        // Phase 2: write the sidecar first, then move the file. A
        // failure undoes only its own item (sidecar removed, file
        // moved back, row reinserted) and never strands the rest of
        // the batch.
        let mut outcome = BatchOutcome::default();
        let mut deleted_names: Vec<String> = Vec::new();
        let mut to_reinsert: Vec<(PendingDelete, String)> = Vec::new();
        for mut item in pending {
            let mut failure: Option<String> = None;
            if item.movable {
                match write_sidecar_atomic_claim(&item.sidecar_path, &item.sidecar_text) {
                    Ok(()) => item.sidecar_written = true,
                    Err(e) => failure = Some(e),
                }
                if failure.is_none() {
                    match claim_move_no_overwrite(&item.src_path, &item.trash_path) {
                        Ok(()) => {
                            if let Err(e) = sync_file_and_parent(&item.trash_path) {
                                if let Err(back) =
                                    claim_move_no_overwrite(&item.trash_path, &item.src_path)
                                {
                                    failure = Some(format!(
                                        "{e}: بازگردانی فایل به کتابخانه ممکن نشد: {back}"
                                    ));
                                } else {
                                    failure = Some(e);
                                }
                            }
                        }
                        Err(e) => failure = Some(e),
                    }
                }
                if failure.is_some() && item.sidecar_written {
                    if let Err(e) = std::fs::remove_file(&item.sidecar_path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            let previous = failure.take().unwrap_or_default();
                            failure = Some(format!(
                                "{previous}: حذف شناسنامه‌ی زباله ممکن نشد: {}",
                                err_text(e)
                            ));
                        }
                    }
                }
            }
            match failure {
                None => {
                    outcome.done += 1;
                    if item.movable {
                        if let Some(trash_name) = item
                            .trash_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                        {
                            outcome.trash_names.push(trash_name);
                        }
                    }
                    deleted_names.push(item.display_name);
                }
                Some(e) => to_reinsert.push((item, e)),
            }
        }

        // Reinsert the rows of items that could not be moved, so
        // their rows and files stay consistent. Failures here are
        // reported in the item message, never swallowed.
        for (item, message) in to_reinsert {
            let result = (|| -> Result<(), String> {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(err_text)?;
                tx.execute(
                    "INSERT INTO files(id, stored_name, original_name, name_norm, size_bytes, sha256, imported_at, subject_id, teacher_id, chapter, lesson, school_year, kind, note, available) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                    params![
                        item.id,
                        item.stored_name,
                        item.original_name,
                        item.name_norm,
                        item.size_bytes,
                        item.sha256,
                        item.imported_at,
                        item.subject_id,
                        item.teacher_id,
                        item.chapter,
                        item.lesson,
                        item.school_year,
                        item.kind,
                        item.note,
                        item.available,
                    ],
                )
                .map_err(err_text)?;
                for tag in &item.tags {
                    if let Some(tag_id) = db::get_or_create(&tx, "tags", tag).map_err(err_text)? {
                        tx.execute(
                            "INSERT OR IGNORE INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
                            params![item.id, tag_id],
                        )
                        .map_err(err_text)?;
                    }
                }
                tx.commit().map_err(err_text)
            })();
            let final_message = match result {
                Ok(()) => message,
                Err(e) => format!("{message}: بازگردانی ردیف فایل ممکن نشد: {e}"),
            };
            outcome.failed.push(BatchFailure {
                name: item.display_name,
                message: final_message,
            });
        }

        // Preflight failures from phase 1 (a missing row, an unsafe
        // stored name, a symlink in place of a stored file) must be
        // reported alongside phase-2 failures, never swallowed.
        let mut all_failed = failed;
        all_failed.extend(outcome.failed);
        outcome.failed = all_failed;
        for name in &deleted_names {
            let _ = db::log(conn, "delete", name);
        }
        Ok(outcome)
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
        ensure_dir_not_symlink(&files_dir)?;
        ensure_dir_not_symlink(&trash_dir)?;
        ensure_dir_not_symlink(&meta_dir)?;

        // Phase 1: read, parse and validate every entry before
        // any file moves. The supplied trash name and the
        // sidecar stored name must each be one plain component;
        // anything else refuses the whole call while the trash
        // is still untouched. An entry whose sidecar is missing
        // or unreadable, or whose trash file is gone, is
        // reported as failed and left in the trash.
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
            let Ok(text) = read_text_capped(&sidecar_path, MAX_SIDECAR_BYTES) else {
                failed.push(BatchFailure {
                    name: name.clone(),
                    message: "فایل شناسنامه‌ی زباله پیدا نشد یا خوانده نشد".to_string(),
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
            let regular = std::fs::symlink_metadata(&trash_path)
                .map(|md| md.is_file() && !md.file_type().is_symlink())
                .unwrap_or(false);
            if !regular {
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
            let original_name = get_str(&["original_name", "name"]).unwrap_or_else(|| name.clone());
            let orig_stored = get_str(&["stored_name"]).unwrap_or_else(|| name.clone());
            if !is_plain_stored_name(&orig_stored) {
                return Err(format!("نام ذخیره‌شده‌ی نامعتبر در زباله: {original_name}"));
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
            let subject = get_str(&["subject", "subject_name"]);
            let chapter = v.get("chapter").and_then(|x| x.as_i64());
            let lesson = v.get("lesson").and_then(|x| x.as_i64());
            let school_year = get_str(&["school_year"]);
            let note = get_str(&["note"]).unwrap_or_default();
            let imported_at = get_str(&["imported_at"]).unwrap_or_else(now_iso);
            // Bounds, consistent with the metadata edit path: a
            // sidecar carrying values outside them fails this
            // entry in the outcome and stays in the trash, ready
            // to inspect or purge, instead of restoring unbounded
            // text into the catalog.
            let out_of_bounds = original_name.chars().count() > MAX_ORIGINAL_NAME_CHARS
                || orig_stored.chars().count() > MAX_STORED_NAME_CHARS
                || subject
                    .as_deref()
                    .is_some_and(|s| s.chars().count() > MAX_SUBJECT_CHARS)
                || school_year
                    .as_deref()
                    .is_some_and(|y| y.chars().count() > MAX_SCHOOL_YEAR_CHARS)
                || note.chars().count() > MAX_NOTE_CHARS
                || imported_at.chars().count() > MAX_IMPORTED_AT_CHARS
                || tags.len() > MAX_TAGS
                || tags.iter().any(|t| t.chars().count() > MAX_TAG_CHARS)
                || chapter.is_some_and(|c| !(1..=MAX_CHAPTER_OR_LESSON).contains(&c))
                || lesson.is_some_and(|l| !(1..=MAX_CHAPTER_OR_LESSON).contains(&l));
            if out_of_bounds {
                failed.push(BatchFailure {
                    name: name.clone(),
                    message: "مقادیر شناسنامه‌ی زباله خارج از محدوده است".to_string(),
                });
                continue;
            }
            pending.push(PendingRestore {
                trash_name: name.clone(),
                trash_path,
                sidecar_path,
                original_name,
                orig_stored,
                subject,
                chapter,
                lesson,
                school_year,
                kind: get_str(&["kind"]).and_then(|k| db::resolve_kind(&k).map(str::to_string)),
                note,
                imported_at,
                tags,
                size_bytes,
                sha,
            });
        }

        // Phase 2: restore one file at a time, outside any long
        // transaction. A same-hash row with healthy bytes is a
        // duplicate and refuses the restore; a same-hash row whose
        // bytes are gone or corrupt is healed in place instead of
        // creating a second row. For a genuinely new file, the
        // subject lookup and id allocation happen inside a short
        // IMMEDIATE transaction that commits a placeholder row;
        // the file move claims its destination without overwriting
        // (the original stored name, then `~1`, `~2`, …); the
        // stored name, tags, and restore log land in one final
        // transaction. On failure the file is moved back to the
        // trash before its row is removed, so a failed undo never
        // strands an untracked file in files/.
        let mut outcome = BatchOutcome {
            failed,
            ..BatchOutcome::default()
        };
        let mut id_floor = highest_file_prefix(&files_dir);
        for item in &pending {
            // A content twin that is already healthy in the library
            // must not be duplicated; an unhealthy one is healed.
            {
                let mut stmt = conn
                    .prepare("SELECT id, stored_name, size_bytes FROM files WHERE sha256 = ?1 ORDER BY id")
                    .map_err(err_text)?;
                let twins = stmt
                    .query_map(params![item.sha], |r| {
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
                let mut unhealthy: Option<(i64, String)> = None;
                let mut healthy_id: Option<i64> = None;
                for (rid, rstored, rsize) in twins {
                    if stored_bytes_match(&files_dir, &rstored, rsize, &item.sha) {
                        healthy_id = Some(rid);
                        break;
                    }
                    if unhealthy.is_none() && is_plain_stored_name(&rstored) {
                        unhealthy = Some((rid, rstored));
                    }
                }
                if let Some(rid) = healthy_id {
                    outcome.failed.push(BatchFailure {
                        name: item.trash_name.clone(),
                        message: format!(
                            "این فایل از قبل در کتابخانه است (محتوای یکسان با فایل {rid})"
                        ),
                    });
                    continue;
                }
                if let Some((rid, old_stored)) = unhealthy {
                    let base = if old_stored.is_empty() {
                        item.orig_stored.as_str()
                    } else {
                        old_stored.as_str()
                    };
                    let mut chosen: Option<String> = None;
                    let mut failure_msg = "نام ذخیره‌شده‌ی مقصد از قبل وجود دارد".to_string();
                    for candidate in restore_dest_candidates(base) {
                        let dest = files_dir.join(&candidate);
                        match claim_move_no_overwrite(&item.trash_path, &dest) {
                            Ok(()) => {
                                chosen = Some(candidate);
                                break;
                            }
                            Err(e) => {
                                failure_msg = e;
                                if std::fs::symlink_metadata(&dest).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let Some(stored_name) = chosen else {
                        outcome.failed.push(BatchFailure {
                            name: item.trash_name.clone(),
                            message: failure_msg,
                        });
                        continue;
                    };
                    let dest = files_dir.join(&stored_name);
                    let mut placement_error = sync_file_and_parent(&dest).err();
                    if placement_error.is_none()
                        && hash_file(&dest).ok().as_deref() != Some(item.sha.as_str())
                    {
                        placement_error =
                            Some("محتوای فایل هنگام بازیابی تغییر کرده است".to_string());
                    }
                    if let Some(e) = placement_error {
                        let back = claim_move_no_overwrite(&dest, &item.trash_path).err();
                        outcome.failed.push(BatchFailure {
                            name: item.trash_name.clone(),
                            message: match back {
                                Some(m) => format!("{e}: بازگردانی فایل به زباله ممکن نشد: {m}"),
                                None => e,
                            },
                        });
                        continue;
                    }
                    let updated = conn.execute(
                        "UPDATE files SET stored_name = ?1, size_bytes = ?2, sha256 = ?3, \
                         available = 1 WHERE id = ?4 AND stored_name = ?5",
                        params![stored_name, item.size_bytes, item.sha, rid, old_stored],
                    );
                    match updated {
                        Ok(1) => {
                            let _ = db::log(
                                conn,
                                "heal",
                                &format!("file id={rid} restored from trash"),
                            );
                            let _ = std::fs::remove_file(&item.sidecar_path);
                            outcome.done += 1;
                            outcome.restored_ids.push(rid);
                        }
                        Ok(_) => {
                            let _ = claim_move_no_overwrite(&dest, &item.trash_path);
                            outcome.failed.push(BatchFailure {
                                name: item.trash_name.clone(),
                                message: "ردیف فایل هم‌زمان تغییر کرده است".to_string(),
                            });
                        }
                        Err(e) => {
                            let _ = claim_move_no_overwrite(&dest, &item.trash_path);
                            outcome.failed.push(BatchFailure {
                                name: item.trash_name.clone(),
                                message: err_text(e),
                            });
                        }
                    }
                    continue;
                }
            }

            // Allocation and claim, with bounded retries.
            let mut placed: Option<(i64, String)> = None;
            let mut failure_msg = "نام ذخیره‌شده‌ی مقصد از قبل وجود دارد".to_string();
            for _attempt in 0..3 {
                // Placeholder-begin: the row is stamped with the
                // allocation time; finishing writes the sidecar's
                // original stamp back (see the pair of helpers).
                let id = match insert_restore_placeholder(conn, item, &mut id_floor) {
                    Ok(id) => id,
                    Err(e) => {
                        failure_msg = e;
                        break;
                    }
                };
                let mut chosen: Option<String> = None;
                for candidate in restore_dest_candidates(&item.orig_stored) {
                    let dest = files_dir.join(&candidate);
                    match claim_move_no_overwrite(&item.trash_path, &dest) {
                        Ok(()) => {
                            chosen = Some(candidate);
                            break;
                        }
                        Err(e) => {
                            failure_msg = e;
                            if std::fs::symlink_metadata(&dest).is_err() {
                                break;
                            }
                        }
                    }
                }
                if let Some(stored_name) = chosen {
                    placed = Some((id, stored_name));
                    break;
                }
                // The move claimed nothing; the trash file has
                // not moved, so removing the conditional
                // placeholder row leaves the entry ready to
                // retry with a fresh allocation.
                let _ = conn.execute(
                    "DELETE FROM files WHERE id = ?1 AND stored_name = ''",
                    params![id],
                );
            }
            let Some((id, stored_name)) = placed else {
                outcome.failed.push(BatchFailure {
                    name: item.trash_name.clone(),
                    message: failure_msg,
                });
                continue;
            };
            let dest = files_dir.join(&stored_name);
            // Undo this placement: claim the file back into the
            // trash without overwriting, and remove the row only
            // once the file is back in the trash. If the move back
            // fails, keep the row consistent with the file that
            // stayed in files/ instead of stranding it untracked.
            let undo_restore = |conn: &Connection, expected: &str| -> Option<String> {
                match claim_move_no_overwrite(&dest, &item.trash_path) {
                    Ok(()) => {}
                    Err(e) => {
                        if std::fs::symlink_metadata(&dest).is_err() {
                            // Nothing to move back; the row can go.
                        } else {
                            if expected.is_empty() {
                                let actual_sha =
                                    hash_file(&dest).unwrap_or_else(|_| item.sha.clone());
                                let actual_size = std::fs::symlink_metadata(&dest)
                                    .map(|md| md.len() as i64)
                                    .unwrap_or(item.size_bytes);
                                let _ = conn.execute(
                                    "UPDATE files SET stored_name = ?1, available = 1, \
                                     imported_at = ?2, sha256 = ?3, size_bytes = ?4 \
                                     WHERE id = ?5 AND stored_name = ''",
                                    params![
                                        stored_name,
                                        item.imported_at,
                                        actual_sha,
                                        actual_size,
                                        id
                                    ],
                                );
                            }
                            return Some(e);
                        }
                    }
                }
                match conn.execute(
                    "DELETE FROM files WHERE id = ?1 AND stored_name = ?2",
                    params![id, expected],
                ) {
                    Ok(_) => None,
                    Err(e) => Some(err_text(e)),
                }
            };
            // Flush the restored file before its row becomes
            // visible, and re-hash the moved content: the trash
            // file must still be the bytes hashed in phase 1.
            let mut placement_error: Option<String> = None;
            if let Err(e) = sync_file_and_parent(&dest) {
                placement_error = Some(e);
            }
            if placement_error.is_none() {
                match hash_file(&dest) {
                    Ok(sha) if sha == item.sha => {}
                    Ok(_) => {
                        placement_error =
                            Some("محتوای فایل هنگام بازیابی تغییر کرده است".to_string());
                    }
                    Err(e) => placement_error = Some(err_text(e)),
                }
            }
            if let Some(e) = placement_error {
                let undo_msg = undo_restore(conn, "");
                outcome.failed.push(BatchFailure {
                    name: item.trash_name.clone(),
                    message: match undo_msg {
                        Some(m) => format!("{e}: بازگردانی فایل به کتابخانه ممکن نشد: {m}"),
                        None => e,
                    },
                });
                continue;
            }
            match finish_restore_placeholder(
                conn,
                id,
                &stored_name,
                &item.imported_at,
                &item.original_name,
                &item.tags,
            ) {
                Ok(1) => {}
                Ok(_) => {
                    let undo_msg = undo_restore(conn, "");
                    outcome.failed.push(BatchFailure {
                        name: item.trash_name.clone(),
                        message: match undo_msg {
                            Some(m) => format!("ردیف فایل پیدا نشد: بازگردانی ناموفق بود: {m}"),
                            None => "ردیف فایل پیدا نشد".to_string(),
                        },
                    });
                    continue;
                }
                Err(e) => {
                    let undo_msg = undo_restore(conn, "");
                    outcome.failed.push(BatchFailure {
                        name: item.trash_name.clone(),
                        message: match undo_msg {
                            Some(m) => format!("{e}: بازگردانی ناموفق بود: {m}"),
                            None => e,
                        },
                    });
                    continue;
                }
            }
            match std::fs::remove_file(&item.sidecar_path) {
                Ok(()) => {
                    outcome.done += 1;
                    outcome.restored_ids.push(id);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    outcome.done += 1;
                    outcome.restored_ids.push(id);
                }
                Err(e) => {
                    outcome.done += 1;
                    outcome.restored_ids.push(id);
                    outcome.failed.push(BatchFailure {
                        name: item.trash_name.clone(),
                        message: format!(
                            "فایل بازیابی شد اما شناسنامه‌ی زباله حذف نشد: {}",
                            err_text(e)
                        ),
                    });
                }
            }
        }
        Ok(outcome)
    }

    /// Permanently delete trash entries (file + sidecar). Irreversible —
    /// the UI always confirms before calling this.
    pub fn purge_trash(
        &self,
        conn: &mut Connection,
        trash_names: &[String],
    ) -> Result<BatchOutcome, String> {
        self.purge_trash_logged(conn, trash_names, "delete_trash")
    }

    fn purge_trash_logged(
        &self,
        conn: &mut Connection,
        trash_names: &[String],
        action: &str,
    ) -> Result<BatchOutcome, String> {
        let files_dir = self.root.join("files");
        let trash_dir = files_dir.join(".trash");
        let meta_dir = files_dir.join(".trash_meta");
        ensure_dir_not_symlink(&files_dir)?;
        ensure_dir_not_symlink(&trash_dir)?;
        ensure_dir_not_symlink(&meta_dir)?;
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
            let note_removal =
                |result: std::io::Result<()>, removed: &mut bool, failure: &mut Option<String>| {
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
            note_removal(std::fs::remove_file(&sidecar), &mut removed, &mut failure);
            if failure.is_none() && removed {
                if let Err(e) = sync_dir(&trash_dir).and_then(|_| sync_dir(&meta_dir)) {
                    failure = Some(e);
                }
            }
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
        if action == "empty_trash" || outcome.done > 0 || !outcome.failed.is_empty() {
            let mut detail = format!("{} files permanently deleted", outcome.done);
            if !outcome.failed.is_empty() {
                detail += &format!(", {} could not be deleted", outcome.failed.len());
            }
            let _ = db::log(conn, action, &detail);
        }
        Ok(outcome)
    }

    /// Permanently delete everything currently in the trash.
    pub fn empty_trash(&self, conn: &mut Connection) -> Result<BatchOutcome, String> {
        let names: Vec<String> = self
            .list_trash()
            .into_iter()
            .map(|e| e.trash_name)
            .collect();
        self.purge_trash_logged(conn, &names, "empty_trash")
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
    let hr =
        unsafe { SHGetKnownFolderPath(&FOLDERID_DOCUMENTS, 0, std::ptr::null_mut(), &mut ptr) };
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

/// Join a stored name onto its folder after checking it: the
/// name must be one plain component, and its final component
/// must not be a symbolic link. Returns the joined path whether
/// or not it exists yet; callers check presence themselves.
pub(crate) fn checked_stored_path(files_dir: &Path, stored_name: &str) -> Result<PathBuf, String> {
    if !is_plain_stored_name(stored_name) {
        return Err(format!("نام ذخیره‌شده‌ی نامعتبر: {stored_name}"));
    }
    let path = files_dir.join(stored_name);
    if let Ok(md) = std::fs::symlink_metadata(&path) {
        if md.file_type().is_symlink() {
            return Err("نام ذخیره‌شده به پیوند نمادین می‌رسد".to_string());
        }
    }
    Ok(path)
}

/// Presence of a stored file for availability purposes: the
/// name must be one plain component and the entry itself must
/// be a regular file. A symbolic link at the stored path —
/// broken or pointing at a real file — never counts as the
/// stored file being present.
pub(crate) fn stored_file_present(files_dir: &Path, stored_name: &str) -> bool {
    is_plain_stored_name(stored_name)
        && std::fs::symlink_metadata(files_dir.join(stored_name))
            .map(|md| md.is_file())
            .unwrap_or(false)
}

/// True when the stored file is a plain regular file whose size
/// matches the catalogued byte count. A truncated or overwritten
/// file of the wrong size is not available, even though its name
/// still exists on disk.
pub(crate) fn stored_file_available(files_dir: &Path, stored_name: &str, size_bytes: i64) -> bool {
    if !is_plain_stored_name(stored_name) || size_bytes < 0 {
        return false;
    }
    std::fs::symlink_metadata(files_dir.join(stored_name))
        .map(|md| md.is_file() && md.len() == size_bytes as u64)
        .unwrap_or(false)
}

/// True when the stored file is present with the catalogued size
/// AND content hash. Same-size corruption must not count as a
/// healthy twin for duplicate, heal, or restore decisions.
pub(crate) fn stored_bytes_match(
    files_dir: &Path,
    stored_name: &str,
    size_bytes: i64,
    sha256: &str,
) -> bool {
    stored_file_available(files_dir, stored_name, size_bytes)
        && hash_file(&files_dir.join(stored_name)).ok().as_deref() == Some(sha256)
}

/// Restore a corrupt stored file by replacing it with `tmp_path`.
/// Intact catalogued bytes are never overwritten: if `dest` already
/// matches `size_bytes`/`sha256`, returns `Ok(false)` so the caller
/// treats the file as a duplicate. Only a missing or corrupt regular
/// file is replaced; symlinks and directories are refused.
pub(crate) fn heal_corrupt_stored(
    tmp_path: &Path,
    dest: &Path,
    size_bytes: i64,
    sha256: &str,
) -> Result<bool, String> {
    let file_name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let parent = dest.parent().unwrap_or(dest);
    if stored_bytes_match(parent, file_name, size_bytes, sha256) {
        return Ok(false);
    }
    match std::fs::symlink_metadata(dest) {
        Ok(md) if md.is_file() && !md.file_type().is_symlink() => {
            std::fs::remove_file(dest).map_err(err_text)?;
        }
        Ok(_) => return Err("مسیر ذخیره‌شده فایل معمولی نیست".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(err_text(e)),
    }
    claim_move_no_overwrite(tmp_path, dest)
        .map(|()| true)
        .map_err(err_text)
}

/// Refuse a folder path whose final component is a symbolic
/// link (or is not a folder at all) before it is created or
/// joined onto. A missing path is fine: the caller creates it.
/// Library subfolders such as `files/`, `.trash/`, and
/// `.trash_meta/` must be real folders inside the library, not
/// links steering writes elsewhere.
fn ensure_dir_not_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) if md.file_type().is_symlink() => {
            Err("مسیر پوشه‌های کتابخانه یک پیوند نمادین است و استفاده نمی‌شود".to_string())
        }
        Ok(md) if md.is_dir() => Ok(()),
        Ok(_) => Err("مسیر پوشه‌های کتابخانه پوشه نیست".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err_text(e)),
    }
}

/// Cap for trash sidecar text read back from disk: a real
/// sidecar stays far below it (its text fields carry their own
/// generous bounds), and anything larger is treated as unreadable
/// instead of being loaded whole.
const MAX_SIDECAR_BYTES: usize = 256 * 1024;

/// Read a whole text file up to `cap` bytes; a larger file is an
/// error, so callers never load unbounded sidecar text.
fn read_text_capped(path: &Path, cap: usize) -> Result<String, std::io::Error> {
    use std::io::Read;
    let md = std::fs::symlink_metadata(path)?;
    if !md.is_file() || md.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > cap {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file is larger than the readable cap",
        ));
    }
    String::from_utf8(buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// True when `path` is an existing real folder (not a symbolic
/// link), for read paths that simply skip a folder that is
/// missing or linked elsewhere.
fn dir_is_plain(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|md| md.is_dir() && !md.file_type().is_symlink())
        .unwrap_or(false)
}

/// A stored name must be one plain file name: no separators, no
/// drive or colon parts, no parent references, no trailing dot
/// or space trimming tricks, on every platform. Rows come from
/// a catalog file that can be copied around by hand, so a name
/// like `../x` must never be able to steer a file operation
/// outside its folder. Shared with sibling modules in the crate.
pub(crate) fn is_plain_stored_name(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.trim_end_matches(['.', ' ']) != name
        || Path::new(name).components().count() != 1
    {
        return false;
    }
    if name.chars().any(|c| {
        let cp = c as u32;
        cp < 0x20
            || (0x7F..=0x9F).contains(&cp)
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return false;
    }
    // Windows device names are reserved even with an extension
    // (CON.txt, NUL.pdf, …); never resolve a stored name to a device.
    let stem = name.split('.').next().unwrap_or(name);
    !matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Copy every regular file below `src_dir` into `dest_dir`,
/// preserving the relative layout. Directory symlinks are not
/// followed (a link cycle in a trash folder must not loop forever);
/// a symlink to a file is copied as its content.
fn copy_tree_files(
    src_dir: &Path,
    dest_dir: &Path,
    created: &mut Vec<PathBuf>,
) -> Result<usize, String> {
    fn walk(
        src: &Path,
        dst: &Path,
        count: &mut usize,
        created: &mut Vec<PathBuf>,
    ) -> Result<(), String> {
        std::fs::create_dir_all(dst).map_err(err_text)?;
        created.push(dst.to_path_buf());
        let read = std::fs::read_dir(src).map_err(err_text)?;
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in &entries {
            let path = entry.path();
            let target = dst.join(entry.file_name());
            let file_type = entry.file_type().map_err(err_text)?;
            if file_type.is_dir() {
                walk(&path, &target, count, created)?;
            } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
                // Copy through a destination temp copy and claim
                // the target name, verifying the source size
                // again after the copy so a source that changed
                // mid-copy fails instead of travelling half-old.
                let src_len = std::fs::metadata(&path).map_err(err_text)?.len();
                let tmp_path = import_temp_path(dst);
                created.push(tmp_path.clone());
                std::fs::copy(&path, &tmp_path).map_err(err_text)?;
                let src_len_after = std::fs::metadata(&path).map_err(err_text)?.len();
                let tmp_len = std::fs::metadata(&tmp_path).map_err(err_text)?.len();
                if src_len_after != src_len || tmp_len != src_len {
                    return Err(
                        "بررسی ناموفق بود: محتوای مبدأ هنگام جابه‌جایی تغییر کرد".to_string()
                    );
                }
                sync_file_and_parent(&tmp_path)?;
                claim_move_no_overwrite(&tmp_path, &target)?;
                created.push(target.clone());
                sync_file_and_parent(&target)?;
                *count += 1;
            }
        }
        Ok(())
    }
    let mut count = 0usize;
    walk(src_dir, dest_dir, &mut count, created)?;
    Ok(count)
}

fn snapshot_file_name() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(".catalog-snapshot-{}-{nanos}-{n}.db", std::process::id())
}

/// Undo a failed relocation at the destination. Only paths
/// recorded as created by this attempt are removed, children
/// before parents; directories are removed only while empty, so
/// anything another process placed in the destination meanwhile
/// is left exactly where it is.
fn cleanup_partial_dest(dest_root: &Path, created: &[PathBuf]) {
    let mut paths: Vec<PathBuf> = created.to_vec();
    paths.reverse();
    for path in &paths {
        if path == dest_root {
            let _ = std::fs::remove_dir(path);
            continue;
        }
        match std::fs::symlink_metadata(path) {
            Ok(md) if md.is_dir() && !md.file_type().is_symlink() => {
                let _ = std::fs::remove_dir(path);
            }
            Ok(_) => {
                let _ = std::fs::remove_file(path);
            }
            Err(_) => {}
        }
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
        let mut read = std::fs::read_dir(&dest_root).map_err(err_text)?;
        if read.next().is_some() {
            return Err("پوشه‌ی مقصد خالی نیست؛ برای جابه‌جایی یک پوشه‌ی خالی یا تازه \
                 انتخاب کن. برای باز کردن یک کتابخانه‌ی موجود، آن را باز کن."
                .to_string());
        }
    }

    let src_files = src_root.join("files");
    let dest_files = dest_root.join("files");
    // Every path this attempt creates at the destination is
    // recorded here; a failed relocation removes only these.
    let mut created: Vec<PathBuf> = Vec::new();
    if let Err(e) = std::fs::create_dir_all(&dest_files) {
        cleanup_partial_dest(&dest_root, &created);
        return Err(err_text(e));
    }
    if !dest_existed {
        created.push(dest_root.clone());
    }
    created.push(dest_files.clone());

    // Consistent catalog snapshot first (VACUUM INTO is the WAL-safe
    // copy); the copy below is driven by the snapshot's rows, so a
    // file imported into the source mid-copy cannot sneak in half.
    let snapshot_path = dest_root.join(snapshot_file_name());
    let snapshot_tmp = snapshot_path.to_string_lossy().into_owned();
    created.push(snapshot_path.clone());
    created.push(PathBuf::from(format!("{snapshot_tmp}-wal")));
    created.push(PathBuf::from(format!("{snapshot_tmp}-shm")));
    let escaped = snapshot_tmp.replace('\'', "''");
    let copy_result = (|| -> Result<Vec<(String, String, String)>, String> {
        // The source is known to exist (it was resolved by the
        // caller): open it existing-only, so a source catalog
        // that vanished meanwhile errors instead of being
        // recreated empty and "relocated" as a fresh library.
        let conn = src.connect_existing_no_sweep()?;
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
                .prepare("SELECT stored_name, sha256, original_name FROM files ORDER BY id")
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
            cleanup_partial_dest(&dest_root, &created);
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
    let mut seen_stored: HashSet<String> = HashSet::new();
    for (stored_name, _sha, original_name) in &rows {
        if stored_name.is_empty() {
            // A placeholder row: an import or restore into the
            // source is incomplete, so the source changed under
            // the move. Name that instead of calling the empty
            // name invalid.
            cleanup_partial_dest(&dest_root, &created);
            return Err(format!(
                "یک ورودی ناتمام در کتابخانه‌ی مبدأ وجود دارد؛ جابه‌جایی انجام نشد: {original_name}"
            ));
        }
        if !is_plain_stored_name(stored_name) {
            cleanup_partial_dest(&dest_root, &created);
            return Err(format!("نام ذخیره‌شده‌ی نامعتبر در کاتالوگ: {original_name}"));
        }
        if !seen_stored.insert(stored_name.clone()) {
            cleanup_partial_dest(&dest_root, &created);
            return Err(format!("نام ذخیره‌شده‌ی تکراری در کاتالوگ: {original_name}"));
        }
        if checked_stored_path(&src_files, stored_name).is_err() {
            cleanup_partial_dest(&dest_root, &created);
            return Err(format!("نام ذخیره‌شده‌ی نامعتبر در کاتالوگ: {original_name}"));
        }
        if !stored_file_present(&src_files, stored_name) {
            missing_stored.insert(stored_name.clone());
        }
    }

    // Copy each present file through a destination temp copy and
    // verify it against the snapshot hash, re-reading the source
    // hash and size around the copy: a source that changed
    // mid-copy fails the relocation cleanly instead of travelling
    // half-old into the new library.
    for (stored_name, expected_sha, _original) in &rows {
        if missing_stored.contains(stored_name) {
            continue;
        }
        let src_path = match checked_stored_path(&src_files, stored_name) {
            Ok(p) => p,
            Err(e) => {
                cleanup_partial_dest(&dest_root, &created);
                return Err(e);
            }
        };
        let dst_path = dest_files.join(stored_name);
        let src_before = match hash_file(&src_path) {
            Ok(h) if h == *expected_sha => h,
            Ok(_) => {
                cleanup_partial_dest(&dest_root, &created);
                return Err(format!("بررسی ناموفق بود: {stored_name}"));
            }
            Err(e) => {
                cleanup_partial_dest(&dest_root, &created);
                return Err(e);
            }
        };
        let tmp_path = import_temp_path(&dest_files);
        created.push(tmp_path.clone());
        if let Err(e) = std::fs::copy(&src_path, &tmp_path) {
            cleanup_partial_dest(&dest_root, &created);
            return Err(err_text(e));
        }
        if let Err(e) = sync_file_and_parent(&tmp_path) {
            cleanup_partial_dest(&dest_root, &created);
            return Err(e);
        }
        let src_len_now = std::fs::metadata(&src_path).map(|m| m.len()).ok();
        let tmp_len_now = std::fs::metadata(&tmp_path).map(|m| m.len()).ok();
        let verified = hash_file(&tmp_path).ok().as_deref() == Some(expected_sha.as_str())
            && hash_file(&src_path).ok().as_deref() == Some(src_before.as_str())
            && src_len_now.is_some()
            && src_len_now == tmp_len_now;
        if !verified {
            cleanup_partial_dest(&dest_root, &created);
            return Err(format!("بررسی ناموفق بود: {stored_name}"));
        }
        if let Err(e) = claim_move_no_overwrite(&tmp_path, &dst_path) {
            cleanup_partial_dest(&dest_root, &created);
            return Err(e);
        }
        created.push(dst_path.clone());
        if let Err(e) = sync_file_and_parent(&dst_path) {
            cleanup_partial_dest(&dest_root, &created);
            return Err(e);
        }
    }

    // The trash folders travel too, or deleted files would silently
    // vanish from the new library's trash.
    for sub in [".trash", ".trash_meta"] {
        let src_sub = src_files.join(sub);
        if src_sub.is_dir() {
            if let Err(e) = copy_tree_files(&src_sub, &dest_files.join(sub), &mut created) {
                cleanup_partial_dest(&dest_root, &created);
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
                    cleanup_partial_dest(&dest_root, &created);
                    return Err(err_text(e));
                }
            };
            let src_hash_before = match hash_file(&src_path) {
                Ok(h) => h,
                Err(e) => {
                    cleanup_partial_dest(&dest_root, &created);
                    return Err(e);
                }
            };
            let tmp_path = import_temp_path(&dest_root);
            created.push(tmp_path.clone());
            if let Err(e) = std::fs::copy(&src_path, &tmp_path) {
                cleanup_partial_dest(&dest_root, &created);
                return Err(err_text(e));
            }
            if let Err(e) = sync_file_and_parent(&tmp_path) {
                cleanup_partial_dest(&dest_root, &created);
                return Err(e);
            }
            let verified = hash_file(&tmp_path).ok().as_deref() == Some(src_hash_before.as_str())
                && hash_file(&src_path).ok().as_deref() == Some(src_hash_before.as_str());
            if !verified {
                cleanup_partial_dest(&dest_root, &created);
                return Err(format!("بررسی ناموفق بود: {name}"));
            }
            let dst_path = dest_root.join(name);
            if let Err(e) = claim_move_no_overwrite(&tmp_path, &dst_path) {
                cleanup_partial_dest(&dest_root, &created);
                return Err(e);
            }
            created.push(dst_path);
            if let Err(e) = sync_file_and_parent(&dest_root.join(name)) {
                cleanup_partial_dest(&dest_root, &created);
                return Err(e);
            }
            feedback_sizes.push((name, size));
        }
    }

    // The catalog lands last, under its real name, only now that
    // every file it references is verified in place. The claim
    // refuses to overwrite a catalog name anything placed at the
    // destination meanwhile.
    let dest_catalog = dest_root.join("catalog.db");
    if let Err(e) = claim_move_no_overwrite(&snapshot_path, &dest_catalog) {
        cleanup_partial_dest(&dest_root, &created);
        return Err(e);
    }
    created.push(dest_catalog.clone());
    if let Err(e) = sync_file_and_parent(&dest_catalog) {
        cleanup_partial_dest(&dest_root, &created);
        return Err(e);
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
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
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
            format!("{} files, {} missing", rows.len(), missing_stored.len())
        };
        let _ = db::log(&dest_conn, "relocate", &detail);
        Ok(())
    })();
    if let Err(e) = verify_result {
        cleanup_partial_dest(&dest_root, &created);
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
        let conn = db::open_existing(&catalog)
            .map_err(|e| format!("این پوشه کتابخانه‌ی خوانایی نیست: {e}"))?;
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
                return Err("این پوشه کتابخانه نیست؛ catalog.db آن از شکل دیگری است".to_string());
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
        let dir = std::env::temp_dir().join(format!("darspack-seedtest-{}", std::process::id()));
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
            assert!(
                dir.join("files").join(&f.stored_name).is_file(),
                "{}",
                f.stored_name
            );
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
        let dir = std::env::temp_dir().join(format!("darspack-updatetest-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("darspack-filebyid-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("darspack-updateone-{}", std::process::id()));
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
        let other = before.iter().find(|f| f.id != target.id).unwrap().clone();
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
        assert_eq!(updated.issue.conflict_ids, listed_target.issue.conflict_ids);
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
        let base = std::env::temp_dir().join(format!("darspack-importtest-{}", std::process::id()));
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
            .import_paths(
                &mut conn,
                &paths,
                Some("1405-1406".to_string()),
                false,
                false,
            )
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
        // Filename hints are review suggestions, never stored.
        assert_eq!(math.chapter, None);
        assert_eq!(math.kind, None);
        assert_eq!(math.school_year.as_deref(), Some("1405-1406"));
        assert!(base.join("library/files").join(&math.stored_name).is_file());

        let math_suggestion = report
            .imported
            .iter()
            .find(|s| s.file_id == math.id)
            .unwrap();
        assert_eq!(math_suggestion.chapter, Some(2));
        assert_eq!(math_suggestion.kind.as_deref(), Some("جزوه"));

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
        let base =
            std::env::temp_dir().join(format!("darspack-detectimport-{}", std::process::id()));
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
        // and no school year stamped when the caller did not supply one.
        let (chapter, subject_id, school_year): (Option<i64>, Option<i64>, Option<String>) = conn
            .query_row(
                "SELECT chapter, subject_id, school_year FROM files WHERE id = ?1",
                rusqlite::params![sug.file_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(chapter, Some(3));
        assert_eq!(subject_id, None);
        assert_eq!(school_year, None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn trash_round_trip_delete_restore_purge() {
        let dir = std::env::temp_dir().join(format!("darspack-trashtest-{}", std::process::id()));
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

        let restored = lib
            .restore_trash(&mut conn, std::slice::from_ref(&trash_name))
            .unwrap();
        assert_eq!(restored.done, 1);
        assert!(restored.failed.is_empty());
        assert!(lib.list_trash().is_empty());
        let after = lib.list_files(&conn).unwrap();
        assert_eq!(after.len(), files.len());
        assert!(after
            .iter()
            .any(|f| f.original_name == victim.original_name));

        // delete again and purge forever
        let restored_file = after
            .iter()
            .find(|f| f.original_name == victim.original_name)
            .unwrap()
            .clone();
        lib.delete_files(&mut conn, &[restored_file.id]).unwrap();
        let trash2 = lib.list_trash();
        assert_eq!(trash2.len(), 1);
        let purged = lib
            .purge_trash(&mut conn, &[trash2[0].trash_name.clone()])
            .unwrap();
        assert_eq!(purged.done, 1);
        assert!(purged.failed.is_empty());
        assert!(lib.list_trash().is_empty());
        assert!(!dir
            .join("files/.trash")
            .join(&trash2[0].trash_name)
            .exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relocate_copies_verified_library_with_trash() {
        let base =
            std::env::temp_dir().join(format!("darspack-relocatetest-{}", std::process::id()));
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
        let base =
            std::env::temp_dir().join(format!("darspack-relocatesafe-{}", std::process::id()));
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
        let base =
            std::env::temp_dir().join(format!("darspack-relocatemissing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = Library::new(base.join("library"));
        let mut conn = src.connect().unwrap();
        src.seed_sample(&mut conn).unwrap();
        let total = SAMPLE.len() as i64;
        let gone = src.list_files(&conn).unwrap().remove(0);
        std::fs::remove_file(src.root().join("files").join(&gone.stored_name)).unwrap();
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
        let base = std::env::temp_dir().join(format!("darspack-switchtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let current = Library::new(base.join("current"));
        let conn = current.connect().unwrap();
        drop(conn);

        // The current folder itself, and a folder inside it.
        assert!(validate_switch_target(current.root(), current.root()).is_err());
        assert!(validate_switch_target(current.root(), &base.join("current/inner")).is_err());
        // A missing folder.
        assert!(validate_switch_target(current.root(), &base.join("does-not-exist")).is_err());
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
        assert!(!is_plain_stored_name("a\u{001b}b.txt"));
        assert!(!is_plain_stored_name("a\u{007f}b.txt"));
        assert!(!is_plain_stored_name("CON.txt"));
        assert!(!is_plain_stored_name("nul.pdf"));
        assert!(!is_plain_stored_name("a*b.txt"));
        assert!(!is_plain_stored_name("a?b.txt"));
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
                    scope.spawn(move || (0..50).map(|_| import_temp_path(dir)).collect::<Vec<_>>()),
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
        let dir =
            std::env::temp_dir().join(format!("darspack-connectexisting-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("darspack-connectreconcile-{}", std::process::id()));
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

        // A file that comes back (at its catalogued size) is picked
        // up by listing too, not by reopening.
        std::fs::write(&stored_path, vec![b'x'; victim.size_bytes as usize]).unwrap();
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
        let dir = std::env::temp_dir().join(format!("darspack-purgetest-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("darspack-deletecrafted-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("darspack-restorecrafted-{}", std::process::id()));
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
        assert!(lib
            .restore_trash(&mut conn, std::slice::from_ref(&trash_name))
            .is_err());
        assert_eq!(lib.summary(&conn).unwrap().total, total_before);
        assert!(dir.join("files/.trash").join(&trash_name).is_file());
        assert!(!dir.join("files/evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn delete_failure_mid_batch_keeps_rows_and_files_consistent() {
        let dir = std::env::temp_dir().join(format!("darspack-deletefail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files = lib.list_files(&conn).unwrap();
        let good = files[0].clone();
        let bad = files[1].clone();
        let total_before = lib.summary(&conn).unwrap().total;

        // A symbolic link where the second stored file belongs
        // is refused as a per-item failure while the first item
        // still completes.
        let outside = dir.join("outside-target.txt");
        std::fs::write(&outside, vec![b'x'; bad.size_bytes as usize]).unwrap();
        let bad_path = dir.join("files").join(&bad.stored_name);
        std::fs::remove_file(&bad_path).unwrap();
        std::os::unix::fs::symlink(&outside, &bad_path).unwrap();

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
        // The refused link was left alone: row present, link and
        // its target present, no trash copy left behind.
        let still_there: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE id = ?1",
                rusqlite::params![bad.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still_there, 1);
        assert!(std::fs::symlink_metadata(&bad_path).is_ok());
        assert_eq!(
            std::fs::read(&outside).unwrap(),
            vec![b'x'; bad.size_bytes as usize]
        );
        assert!(!dir.join("files/.trash").join(&bad.stored_name).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_failure_mid_batch_keeps_trash_and_rows_consistent() {
        let dir = std::env::temp_dir().join(format!("darspack-restorefail-{}", std::process::id()));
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

        // Replace the bad entry's trash file with a directory:
        // it no longer reads as a trash file, so that entry fails
        // while the good one still restores.
        let bad_trash_path = dir.join("files/.trash").join(&bad_trash);
        std::fs::remove_file(&bad_trash_path).unwrap();
        std::fs::create_dir_all(&bad_trash_path).unwrap();

        // Bad entry first: the batch continues with the good one.
        let outcome = lib
            .restore_trash(&mut conn, &[bad_trash.clone(), good_trash.clone()])
            .unwrap();
        assert_eq!(outcome.done, 1);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].name, bad_trash);
        assert_eq!(lib.summary(&conn).unwrap().total, total_before + 1);
        // Failed entry: trash path and sidecar untouched, no row.
        assert!(dir.join("files/.trash").join(&bad_trash).is_dir());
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
        assert!(restored
            .iter()
            .any(|f| f.original_name == good.original_name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_advances_past_blocking_directory() {
        let base =
            std::env::temp_dir().join(format!("darspack-importblock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("a-first.txt"), "first content\n").unwrap();
        std::fs::write(src_dir.join("b-second.md"), "second content\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        // A directory at the first generated stored path advances
        // the allocation past it; every later same-prefix import
        // sees the same advance instead of failing on the blocker.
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
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.imported.len(), 2);
        assert_eq!(lib.summary(&conn).unwrap().total, 2);
        let rows = lib.list_files(&conn).unwrap();
        let first = rows
            .iter()
            .find(|f| f.original_name == "a-first.txt")
            .unwrap();
        assert_eq!(first.stored_name, "000002.txt");
        for row in &rows {
            assert!(base.join("library/files").join(&row.stored_name).is_file());
        }
        // No temp file remains, and the blocking directory is
        // untouched.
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
        let base =
            std::env::temp_dir().join(format!("darspack-orphanimport-{}", std::process::id()));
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
        assert_eq!(
            std::fs::read_to_string(&orphan).unwrap(),
            "orphan content\n"
        );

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
            std::fs::read_to_string(base.join("library/files").join(&rows[0].stored_name)).unwrap(),
            "new content\n"
        );
        assert_eq!(
            std::fs::read_to_string(&orphan).unwrap(),
            "orphan content\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_never_overwrites_orphan_at_original_name() {
        let base =
            std::env::temp_dir().join(format!("darspack-orphanrestore-{}", std::process::id()));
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
        std::fs::write(base.join("library/files/000001.txt"), "orphan content\n").unwrap();

        let outcome = lib.restore_trash(&mut conn, &[trash_name]).unwrap();
        assert_eq!(outcome.done, 1);
        assert!(outcome.failed.is_empty());
        assert_eq!(
            std::fs::read_to_string(base.join("library/files/000001.txt")).unwrap(),
            "orphan content\n"
        );
        let rows = lib.list_files(&conn).unwrap();
        let restored = rows.iter().find(|f| f.original_name == "keep.txt").unwrap();
        assert_ne!(restored.stored_name, "000001.txt");
        assert_eq!(
            std::fs::read_to_string(base.join("library/files").join(&restored.stored_name))
                .unwrap(),
            "trashed content\n"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_file_reconciled_and_reimport_repairs() {
        let base = std::env::temp_dir().join(format!("darspack-repairtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        let src_file = src_dir.join("doc.txt");
        std::fs::write(&src_file, "repair me\n").unwrap();

        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let path = vec![src_file.to_string_lossy().into_owned()];
        let report = lib
            .import_paths(
                &mut conn,
                &path,
                Some("1405-1406".to_string()),
                false,
                false,
            )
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
            .import_paths(
                &mut conn,
                &path,
                Some("1405-1406".to_string()),
                false,
                false,
            )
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
        let base =
            std::env::temp_dir().join(format!("darspack-blockimport-{}", std::process::id()));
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
        let base = std::env::temp_dir().join(format!("darspack-linkimport-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("darspack-corrupttrash-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("darspack-purgepartial-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("darspack-metabounds-{}", std::process::id()));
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
    fn update_meta_without_kind_keeps_the_stored_kind() {
        let dir = std::env::temp_dir().join(format!("darspack-metakind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let target = lib.list_files(&conn).unwrap().remove(0);
        let original_kind = target.kind.clone();
        assert!(original_kind.is_some());

        let edit = |file_id: i64| UpdateMeta {
            file_id,
            subject_name: "ریاضی".to_string(),
            chapter: Some(1),
            lesson: Some(2),
            kind: None,
            school_year: Some("1405-1406".to_string()),
            note: "یادداشت".to_string(),
            tags: vec!["مهم".to_string()],
        };

        // An edit that does not mention the kind keeps the stored one.
        let updated = lib.update_meta(&mut conn, &edit(target.id)).unwrap();
        assert_eq!(updated.kind, original_kind);

        // A row without a kind stays without one.
        conn.execute(
            "UPDATE files SET kind = NULL WHERE id = ?1",
            rusqlite::params![target.id],
        )
        .unwrap();
        let updated = lib.update_meta(&mut conn, &edit(target.id)).unwrap();
        assert_eq!(updated.kind, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crafted_stored_name_counts_as_missing_on_list_and_reopen() {
        let dir = std::env::temp_dir().join(format!("darspack-craftedrow-{}", std::process::id()));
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
        let base =
            std::env::temp_dir().join(format!("darspack-reloccrafted-{}", std::process::id()));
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
        assert_eq!(src.summary(&conn).unwrap().total, SAMPLE.len() as i64);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn seed_skips_blocking_directory_at_first_generated_name() {
        let dir = std::env::temp_dir().join(format!("darspack-seedskip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();

        // A directory at the first generated name advances the
        // allocation past it instead of wedging the seed.
        let blocker = dir.join("files/000001.txt");
        std::fs::create_dir_all(&blocker).unwrap();
        assert_eq!(lib.seed_sample(&mut conn).unwrap(), SAMPLE.len());
        assert_eq!(lib.summary(&conn).unwrap().total, SAMPLE.len() as i64);
        assert!(blocker.is_dir(), "the blocking directory is untouched");
        for f in lib.list_files(&conn).unwrap() {
            assert_ne!(f.stored_name, "000001.txt");
            assert!(dir.join("files").join(&f.stored_name).is_file());
        }
        let leftovers: Vec<String> = std::fs::read_dir(dir.join("files"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".imp_tmp_"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn seed_second_attempt_keeps_winner_files() {
        // Sequential stand-in for two attempts racing: the second
        // attempt refuses on the non-empty catalog and must not
        // remove or alter the first attempt's files.
        let dir = std::env::temp_dir().join(format!("darspack-seedsecond-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let mut contents: Vec<(String, String)> = Vec::new();
        for f in lib.list_files(&conn).unwrap() {
            let text = std::fs::read_to_string(dir.join("files").join(&f.stored_name)).unwrap();
            contents.push((f.stored_name, text));
        }
        assert!(lib.seed_sample(&mut conn).is_err());
        assert_eq!(lib.summary(&conn).unwrap().total, SAMPLE.len() as i64);
        for (stored_name, text) in &contents {
            assert_eq!(
                &std::fs::read_to_string(dir.join("files").join(stored_name)).unwrap(),
                text,
                "{stored_name} changed after the refused second attempt"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholder_sweep_removes_stale_and_keeps_fresh() {
        let dir = std::env::temp_dir().join(format!("darspack-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let conn = lib.connect().unwrap();
        let placeholder = |conn: &Connection, original: &str, stamp: String| {
            conn.execute(
                "INSERT INTO files(stored_name, original_name, name_norm, size_bytes, \
                 sha256, imported_at, available) \
                 VALUES ('', ?1, ?1, 1, 'aa', ?2, 0)",
                params![original, stamp],
            )
            .unwrap();
        };
        placeholder(&conn, "stale.txt", "2020-01-01T00:00:00".to_string());
        // An unparseable stamp proves nothing about age: the row
        // is kept, never swept.
        placeholder(&conn, "garbage.txt", "not-a-date".to_string());
        placeholder(&conn, "fresh.txt", now_iso());
        assert_eq!(lib.sweep_stale_placeholders(&conn).unwrap(), 1);
        let remaining: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT original_name FROM files WHERE stored_name = ''")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(remaining.len(), 2, "fresh and unparseable rows stay");
        assert!(remaining.iter().any(|n| n == "fresh.txt"), "{remaining:?}");
        assert!(
            remaining.iter().any(|n| n == "garbage.txt"),
            "{remaining:?}"
        );

        // Opening the library sweeps a placeholder gone stale
        // since it was written, without any explicit call.
        placeholder(&conn, "stale-again.txt", "2020-06-01T00:00:00".to_string());
        drop(conn);
        let conn = lib.connect().unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE stored_name = ''",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 2, "the fresh and unparseable placeholders remain");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_quarantines_aged_orphans_and_reaps_aged_temps() {
        let dir = std::env::temp_dir().join(format!("darspack-orphans-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let files_dir = dir.join("files");
        let referenced: String = conn
            .query_row(
                "SELECT stored_name FROM files WHERE stored_name <> '' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let aged = SystemTime::now() - std::time::Duration::from_secs(3600);
        let write_aged = |name: &str| {
            let path = files_dir.join(name);
            std::fs::write(&path, b"x").unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(aged))
                .unwrap();
        };
        write_aged("000777.txt");
        write_aged(".imp_tmp_old");
        write_aged("notes.txt");
        std::fs::write(files_dir.join("000888.txt"), b"y").unwrap();
        std::fs::write(files_dir.join(".imp_tmp_fresh"), b"z").unwrap();
        drop(conn);

        // The next desktop open quarantines aged unreferenced
        // stored files and reaps aged temps, nothing else.
        let _conn = lib.connect().unwrap();
        assert!(
            files_dir.join(".orphans").join("000777.txt").exists(),
            "aged orphan is quarantined, content kept"
        );
        assert!(!files_dir.join("000777.txt").exists());
        assert!(
            files_dir.join("000888.txt").exists(),
            "a fresh orphan is untouched"
        );
        assert!(
            files_dir.join(&referenced).exists(),
            "a referenced file is untouched"
        );
        assert!(
            !files_dir.join(".imp_tmp_old").exists(),
            "an aged temp is reaped"
        );
        assert!(
            files_dir.join(".imp_tmp_fresh").exists(),
            "a fresh temp is kept"
        );
        assert!(
            files_dir.join("notes.txt").exists(),
            "a non-generated name is left alone"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_placeholder_survives_sweep_between_begin_and_finish() {
        // A restore's placeholder row must survive a library open
        // (and its sweep) in another connection between the
        // placeholder insert and the finish update, whatever the
        // sidecar's original import stamp was: far in the past or
        // not a date at all. The finished row carries the sidecar
        // stamp byte for byte.
        let dir =
            std::env::temp_dir().join(format!("darspack-restoresweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        let files_dir = dir.join("files");
        let mut id_floor = highest_file_prefix(&files_dir);
        let mut placed: Vec<(i64, String, String)> = Vec::new();
        for (index, stamp) in ["2020-01-01T00:00:00", "not-a-date"].iter().enumerate() {
            let trash_name = format!("00000{}.txt", index + 1);
            let item = PendingRestore {
                trash_name: trash_name.clone(),
                trash_path: files_dir.join(".trash").join(&trash_name),
                sidecar_path: files_dir
                    .join(".trash_meta")
                    .join(format!("{trash_name}.json")),
                original_name: format!("case{index}.txt"),
                orig_stored: trash_name.clone(),
                subject: None,
                chapter: None,
                lesson: None,
                school_year: None,
                kind: None,
                note: String::new(),
                imported_at: stamp.to_string(),
                tags: Vec::new(),
                size_bytes: 1,
                sha: "aa".repeat(32),
            };
            let id = insert_restore_placeholder(&mut conn, &item, &mut id_floor).unwrap();
            placed.push((id, trash_name, stamp.to_string()));
        }
        drop(conn);

        // A fresh library open runs the placeholder sweep while
        // both restores are still in flight.
        let mut conn = lib.connect().unwrap();
        let still_open: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE stored_name = ''",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still_open, 2, "both live placeholders survive the sweep");

        for (id, stored_name, stamp) in &placed {
            assert_eq!(
                finish_restore_placeholder(&mut conn, *id, stored_name, stamp, "case.txt", &[])
                    .unwrap(),
                1
            );
            let finished: (String, String) = conn
                .query_row(
                    "SELECT stored_name, imported_at FROM files WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(finished.0, *stored_name);
            assert_eq!(
                finished.1, *stamp,
                "the finished row carries the sidecar stamp exactly"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_with_old_or_unparseable_sidecar_stamp_keeps_that_stamp() {
        for (index, stamp) in ["2020-01-01T00:00:00", "not-a-date"].iter().enumerate() {
            let dir = std::env::temp_dir().join(format!(
                "darspack-restorestamp-{index}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            let lib = Library::new(dir.clone());
            let mut conn = lib.connect().unwrap();
            lib.seed_sample(&mut conn).unwrap();
            let victim = lib.list_files(&conn).unwrap().remove(0);
            lib.delete_files(&mut conn, &[victim.id]).unwrap();
            let trash_name = lib.list_trash()[0].trash_name.clone();
            let sidecar_path = dir
                .join("files/.trash_meta")
                .join(format!("{trash_name}.json"));
            let mut v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&sidecar_path).unwrap()).unwrap();
            v["imported_at"] = serde_json::json!(stamp);
            std::fs::write(&sidecar_path, serde_json::to_string_pretty(&v).unwrap()).unwrap();

            let outcome = lib.restore_trash(&mut conn, &[trash_name]).unwrap();
            assert_eq!(outcome.done, 1, "{outcome:?}");
            assert!(outcome.failed.is_empty(), "{outcome:?}");
            let kept: String = conn
                .query_row(
                    "SELECT imported_at FROM files WHERE original_name = ?1",
                    params![victim.original_name],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(kept, *stamp);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn next_free_file_id_skips_blocking_directory_and_huge_prefix() {
        let dir = std::env::temp_dir().join(format!("darspack-nextfree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let conn = lib.connect().unwrap();
        let files_dir = dir.join("files");
        std::fs::create_dir_all(files_dir.join("000007.txt")).unwrap();
        std::fs::write(files_dir.join("000003.txt"), "orphan\n").unwrap();
        assert_eq!(next_free_file_id(&conn, &files_dir).unwrap(), 8);
        // A digit run too long for an i64 is ignored safely: no
        // formatted id name can ever equal it.
        std::fs::write(files_dir.join("99999999999999999999999999.txt"), "huge\n").unwrap();
        assert_eq!(next_free_file_id(&conn, &files_dir).unwrap(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidecar_atomic_claim_refuses_overwrite() {
        let dir =
            std::env::temp_dir().join(format!("darspack-sidecarclaim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meta_dir = dir.join("files/.trash_meta");
        std::fs::create_dir_all(&meta_dir).unwrap();
        let dest = meta_dir.join("000001.txt.json");
        std::fs::write(&dest, "keep\n").unwrap();
        assert!(write_sidecar_atomic_claim(&dest, "new\n").is_err());
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "keep\n");
        let names: Vec<String> = std::fs::read_dir(&meta_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["000001.txt.json".to_string()], "no temp left");
        // A free destination is written whole.
        let free = meta_dir.join("000002.txt.json");
        write_sidecar_atomic_claim(&free, "whole\n").unwrap();
        assert_eq!(std::fs::read_to_string(&free).unwrap(), "whole\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trash_candidate_avoids_both_folders_and_the_claimed_set() {
        let dir =
            std::env::temp_dir().join(format!("darspack-trashcandidate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let trash_dir = dir.join("files/.trash");
        let meta_dir = dir.join("files/.trash_meta");
        std::fs::create_dir_all(&trash_dir).unwrap();
        std::fs::create_dir_all(&meta_dir).unwrap();
        // The plain name is taken in the trash folder and the
        // first suffix is taken by a sidecar alone: the next
        // free candidate must skip both.
        std::fs::write(trash_dir.join("000001.txt"), "x").unwrap();
        std::fs::write(meta_dir.join("000001~1.txt.json"), "{}").unwrap();
        let claimed: HashSet<String> = ["000002.txt".to_string()].into_iter().collect();
        assert_eq!(
            trash_candidate_name_avoiding("000001.txt", &trash_dir, &meta_dir, &claimed),
            "000001~2.txt"
        );
        assert_eq!(
            trash_candidate_name_avoiding("000002.txt", &trash_dir, &meta_dir, &claimed),
            "000002~1.txt"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn delete_sidecar_carries_python_compatible_fields() {
        let dir = std::env::temp_dir().join(format!("darspack-trashfields-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("incoming");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("notes.txt"), "notes content\n").unwrap();
        let lib = Library::new(dir.join("library"));
        let mut conn = lib.connect().unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[src.join("notes.txt").to_string_lossy().into_owned()],
                None,
                false,
                false,
            )
            .unwrap();
        let file_id = report.imported[0].file_id;
        lib.update_meta(
            &mut conn,
            &UpdateMeta {
                file_id,
                subject_name: "ریاضی".to_string(),
                chapter: Some(3),
                lesson: None,
                kind: Some("جزوه".to_string()),
                school_year: Some("1405-1406".to_string()),
                note: "یادداشت".to_string(),
                tags: vec!["مهم".to_string()],
            },
        )
        .unwrap();
        let row = lib.file_by_id(&conn, file_id).unwrap().unwrap();
        let outcome = lib.delete_files(&mut conn, &[file_id]).unwrap();
        assert_eq!(outcome.done, 1);
        assert_eq!(outcome.trash_names.len(), 1);
        let sidecar_path = dir
            .join("library/files/.trash_meta")
            .join(format!("{}.json", outcome.trash_names[0]));
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&sidecar_path).unwrap()).unwrap();
        assert_eq!(meta["subject_name"], "ریاضی");
        assert!(meta["subject_id"].as_i64().is_some());
        assert_eq!(meta["size"], row.size_bytes);
        assert_eq!(meta["sha256"], row.sha256);
        assert_eq!(meta["stored_name"], row.stored_name);
        assert_eq!(meta["original_name"], row.original_name);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_refuses_healthy_duplicate_and_heals_missing_row() {
        let dir = std::env::temp_dir().join(format!("darspack-restoreheal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("incoming");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), "a content\n").unwrap();
        std::fs::write(src.join("b.txt"), "b content\n").unwrap();
        let lib = Library::new(dir.join("library"));
        let mut conn = lib.connect().unwrap();
        lib.import_paths(
            &mut conn,
            &[
                src.join("a.txt").to_string_lossy().into_owned(),
                src.join("b.txt").to_string_lossy().into_owned(),
            ],
            None,
            false,
            false,
        )
        .unwrap();
        let first = lib
            .list_files(&conn)
            .unwrap()
            .into_iter()
            .find(|f| f.original_name == "a.txt")
            .unwrap();
        lib.delete_files(&mut conn, &[first.id]).unwrap();
        let trash_name = lib.list_trash()[0].trash_name.clone();

        // Re-import the same bytes: a healthy row now owns this hash.
        let second = lib
            .import_paths(
                &mut conn,
                &[src.join("a.txt").to_string_lossy().into_owned()],
                None,
                false,
                false,
            )
            .unwrap();
        let twin_id = second.imported[0].file_id;
        let twin_stored = lib.file_by_id(&conn, twin_id).unwrap().unwrap().stored_name;
        let outcome = lib
            .restore_trash(&mut conn, std::slice::from_ref(&trash_name))
            .unwrap();
        assert_eq!(outcome.done, 0);
        assert_eq!(outcome.failed.len(), 1);
        assert!(!outcome.failed[0].message.is_empty());
        assert_eq!(lib.list_trash().len(), 1);

        // Lose the twin's file: restoring now heals that row instead
        // of creating another one.
        std::fs::remove_file(dir.join("library/files").join(&twin_stored)).unwrap();
        let outcome = lib
            .restore_trash(&mut conn, std::slice::from_ref(&trash_name))
            .unwrap();
        assert_eq!(outcome.done, 1);
        assert_eq!(outcome.restored_ids, vec![twin_id]);
        assert!(outcome.failed.is_empty());
        let rows = lib.list_files(&conn).unwrap();
        assert_eq!(rows.len(), 2, "no duplicate row was created");
        assert!(rows.iter().all(|f| f.available));
        assert!(lib.list_trash().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_collision_keeps_original_stem_with_tilde() {
        let dir =
            std::env::temp_dir().join(format!("darspack-restoretilde-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("incoming");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("keep.txt"), "trashed content\n").unwrap();
        let lib = Library::new(dir.join("library"));
        let mut conn = lib.connect().unwrap();
        lib.import_paths(
            &mut conn,
            &[src.join("keep.txt").to_string_lossy().into_owned()],
            None,
            false,
            false,
        )
        .unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        let original_stored = victim.stored_name.clone();
        lib.delete_files(&mut conn, &[victim.id]).unwrap();
        let trash_name = lib.list_trash()[0].trash_name.clone();

        std::fs::write(
            dir.join("library/files").join(&original_stored),
            "collision content\n",
        )
        .unwrap();
        let outcome = lib
            .restore_trash(&mut conn, std::slice::from_ref(&trash_name))
            .unwrap();
        assert_eq!(outcome.done, 1);
        let restored = lib
            .file_by_id(&conn, outcome.restored_ids[0])
            .unwrap()
            .unwrap();
        assert!(restored.stored_name.contains('~'));
        assert_eq!(
            std::fs::read_to_string(dir.join("library/files").join(&original_stored)).unwrap(),
            "collision content\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("library/files").join(&restored.stored_name)).unwrap(),
            "trashed content\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stored_file_available_flags_wrong_size() {
        let dir = std::env::temp_dir().join(format!("darspack-sizeavail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("000001.txt"), "abc").unwrap();
        assert!(stored_file_available(&dir, "000001.txt", 3));
        assert!(!stored_file_available(&dir, "000001.txt", 2));
        assert!(stored_bytes_match(
            &dir,
            "000001.txt",
            3,
            &sha256_hex(b"abc")
        ));
        assert!(!stored_bytes_match(
            &dir,
            "000001.txt",
            3,
            &sha256_hex(b"xyz")
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stored_file_present_rejects_symlinks_and_broken_links() {
        let dir =
            std::env::temp_dir().join(format!("darspack-storedpresent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files_dir = dir.join("files");
        std::fs::create_dir_all(&files_dir).unwrap();
        std::fs::write(files_dir.join("real.txt"), "x").unwrap();
        std::os::unix::fs::symlink("real.txt", files_dir.join("000001.txt")).unwrap();
        std::os::unix::fs::symlink("gone.txt", files_dir.join("000002.txt")).unwrap();
        assert!(stored_file_present(&files_dir, "real.txt"));
        assert!(
            !stored_file_present(&files_dir, "000001.txt"),
            "a link to a file is not the stored file"
        );
        assert!(!stored_file_present(&files_dir, "000002.txt"));
        assert!(!stored_file_present(&files_dir, "missing.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_meta_accepts_chapter_up_to_999() {
        let dir =
            std::env::temp_dir().join(format!("darspack-chapterbound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let target = lib.list_files(&conn).unwrap().remove(0);
        let draft = |chapter: Option<i64>, lesson: Option<i64>| UpdateMeta {
            file_id: target.id,
            subject_name: "ریاضی".to_string(),
            chapter,
            lesson,
            kind: Some("جزوه".to_string()),
            school_year: Some("1405-1406".to_string()),
            note: "یادداشت".to_string(),
            tags: vec!["مهم".to_string()],
        };
        let err = lib
            .update_meta(&mut conn, &draft(Some(1000), None))
            .unwrap_err();
        assert!(err.contains("۹۹۹"), "message names the bound: {err}");
        assert!(lib
            .update_meta(&mut conn, &draft(None, Some(1000)))
            .is_err());
        let ok = lib
            .update_meta(&mut conn, &draft(Some(999), Some(999)))
            .unwrap();
        assert_eq!(ok.chapter, Some(999));
        assert_eq!(ok.lesson, Some(999));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_bounds_reject_out_of_range_sidecar() {
        let dir =
            std::env::temp_dir().join(format!("darspack-restorebounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        let victim = lib.list_files(&conn).unwrap().remove(0);
        lib.delete_files(&mut conn, &[victim.id]).unwrap();
        let trash_name = lib.list_trash()[0].trash_name.clone();
        let total_before = lib.summary(&conn).unwrap().total;
        let sidecar_path = dir
            .join("files/.trash_meta")
            .join(format!("{trash_name}.json"));
        let mut v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&sidecar_path).unwrap()).unwrap();
        v["chapter"] = serde_json::json!(1000);
        std::fs::write(&sidecar_path, serde_json::to_string_pretty(&v).unwrap()).unwrap();

        let outcome = lib
            .restore_trash(&mut conn, std::slice::from_ref(&trash_name))
            .unwrap();
        assert_eq!(outcome.done, 0);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].name, trash_name);
        assert!(!outcome.failed[0].message.is_empty());
        assert_eq!(lib.summary(&conn).unwrap().total, total_before);
        assert!(dir.join("files/.trash").join(&trash_name).is_file());
        assert!(sidecar_path.is_file(), "the entry stays for inspection");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_existing_refuses_incomplete_catalog_without_creating() {
        let dir = std::env::temp_dir().join(format!(
            "darspack-existingincomplete-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lib = Library::new(dir.clone());
        // An empty file named catalog.db is not a catalog: the
        // existing-only open refuses, creates no tables, and
        // creates no files folder.
        std::fs::write(dir.join("catalog.db"), "").unwrap();
        assert!(lib.connect_existing().is_err());
        assert!(!dir.join("files").exists());
        assert_eq!(
            std::fs::metadata(dir.join("catalog.db")).unwrap().len(),
            0,
            "the file is untouched"
        );
        // And a vanished catalog in an existing folder errors
        // instead of being silently recreated.
        std::fs::remove_file(dir.join("catalog.db")).unwrap();
        assert!(lib.connect_existing().is_err());
        assert!(!dir.join("catalog.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_existing_readwrite_at_creates_nothing_and_skips_the_sweep() {
        let dir = std::env::temp_dir().join(format!("darspack-readwriteat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        // Missing folder and missing catalog both refuse, and
        // the refused open creates neither catalog nor files/.
        assert!(Library::open_existing_readwrite_at(&dir).is_err());
        assert!(!dir.join("catalog.db").exists());
        let conn = lib.connect().unwrap();
        conn.execute(
            "INSERT INTO files(stored_name, original_name, name_norm, size_bytes, \
             sha256, imported_at, available) \
             VALUES ('', 'stale.txt', 'stale.txt', 1, 'aa', '2020-01-01T00:00:00', 0)",
            [],
        )
        .unwrap();
        drop(conn);

        let opened = Library::open_existing_readwrite_at(&dir).unwrap();
        let conn = opened.connect_existing_no_sweep().unwrap();
        let placeholders: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE stored_name = ''",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(placeholders, 1, "the no-sweep open leaves rows alone");
        drop(conn);
        // The desktop existing-open still sweeps the stale row.
        let conn = lib.connect_existing().unwrap();
        let placeholders: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE stored_name = ''",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(placeholders, 0, "the desktop open sweeps as before");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_v2_catalog_migrates_to_v3_on_open() {
        let dir = std::env::temp_dir().join(format!("darspack-v2migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::new(dir.clone());
        let conn = lib.connect().unwrap();
        drop(conn);

        let rewind = |conn: &Connection| {
            conn.execute_batch(
                "DROP INDEX idx_files_subject; \
                 DROP INDEX idx_files_available; \
                 DROP INDEX idx_log_ts; \
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        };
        let assert_v3 = |conn: &Connection| {
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, db::SCHEMA_VERSION);
            for index in ["idx_files_subject", "idx_files_available", "idx_log_ts"] {
                let found: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master \
                         WHERE type = 'index' AND name = ?1",
                        params![index],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(found, 1, "{index} restored by migration");
            }
        };

        let conn = lib.connect_existing().unwrap();
        rewind(&conn);
        drop(conn);
        let opened = Library::open_existing_readwrite_at(&dir).unwrap();
        let conn = opened.connect_existing_no_sweep().unwrap();
        assert_v3(&conn);
        drop(conn);

        let conn = lib.connect_existing().unwrap();
        rewind(&conn);
        drop(conn);
        let conn = lib.connect_existing().unwrap();
        assert_v3(&conn);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn open_existing_readwrite_at_refuses_a_symlinked_catalog() {
        let base =
            std::env::temp_dir().join(format!("darspack-readwriteatlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let real = Library::new(base.join("real"));
        let conn = real.connect().unwrap();
        drop(conn);
        let linked_root = base.join("linked");
        std::fs::create_dir_all(&linked_root).unwrap();
        std::os::unix::fs::symlink(base.join("real/catalog.db"), linked_root.join("catalog.db"))
            .unwrap();
        assert!(Library::open_existing_readwrite_at(&linked_root).is_err());
        assert!(Library::new(linked_root.clone())
            .connect_existing_no_sweep()
            .is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    struct DeadGate;

    impl CommitGate for DeadGate {
        fn hold(&self) -> Option<Box<dyn Send + '_>> {
            None
        }
    }

    struct FirstHoldOnlyGate {
        calls: AtomicU64,
    }

    impl CommitGate for FirstHoldOnlyGate {
        fn hold(&self) -> Option<Box<dyn Send + '_>> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Some(Box::new(()))
            } else {
                None
            }
        }
    }

    #[test]
    fn gated_import_with_a_dead_gate_writes_and_logs_nothing() {
        let base = std::env::temp_dir().join(format!("darspack-gatedead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("a-first.txt"), "first content\n").unwrap();
        std::fs::write(src_dir.join("b-second.txt"), "second content\n").unwrap();
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();

        let report = lib
            .import_paths_gated(
                &mut conn,
                &[src_dir.to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
                Some(&DeadGate),
            )
            .unwrap();
        assert!(report.imported.is_empty(), "{report:?}");
        assert_eq!(report.failed.len(), 2, "{report:?}");
        assert!(report.skipped.is_empty(), "{report:?}");
        assert_eq!(lib.summary(&conn).unwrap().total, 0);
        let skips: i64 = conn
            .query_row("SELECT COUNT(*) FROM import_skips", [], |r| r.get(0))
            .unwrap();
        assert_eq!(skips, 0, "a gate refusal writes no skip-log entry");
        let leftovers: Vec<String> = std::fs::read_dir(base.join("library/files"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temp file is left behind: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn gated_import_gate_refusal_at_the_claim_leaves_no_placeholder() {
        let base = std::env::temp_dir().join(format!("darspack-gateclaim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("only.txt"), "only content\n").unwrap();
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        let gate = FirstHoldOnlyGate {
            calls: AtomicU64::new(0),
        };

        // The first hold (decision) succeeds, the second (claim
        // rename) refuses: the placeholder row inserted by the
        // decision must be removed again.
        let report = lib
            .import_paths_gated(
                &mut conn,
                &[src_dir.to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
                Some(&gate),
            )
            .unwrap();
        assert!(report.imported.is_empty(), "{report:?}");
        assert_eq!(report.failed, vec!["only.txt".to_string()]);
        assert_eq!(lib.summary(&conn).unwrap().total, 0);
        let skips: i64 = conn
            .query_row("SELECT COUNT(*) FROM import_skips", [], |r| r.get(0))
            .unwrap();
        assert_eq!(skips, 0);
        let leftovers: Vec<String> = std::fs::read_dir(base.join("library/files"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temp file is left behind: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_treats_same_hash_placeholder_as_duplicate_in_flight() {
        let base =
            std::env::temp_dir().join(format!("darspack-importinflight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("incoming.txt"), "shared content\n").unwrap();
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        // A placeholder row (empty stored name) with the same
        // hash stands in for another attempt still placing the
        // file. Computed the same way the importer hashes.
        let sha = hash_file(&src_dir.join("incoming.txt")).unwrap();
        conn.execute(
            "INSERT INTO files(stored_name, original_name, name_norm, size_bytes, \
             sha256, imported_at, available) \
             VALUES ('', 'placed-first.txt', 'placed-first.txt', 15, ?1, ?2, 0)",
            params![sha, now_iso()],
        )
        .unwrap();

        let report = lib
            .import_paths(
                &mut conn,
                &[src_dir.join("incoming.txt").to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert!(report.imported.is_empty(), "{report:?}");
        assert_eq!(report.skipped.len(), 1, "{report:?}");
        assert_eq!(report.skipped[0].duplicate_of, "placed-first.txt");
        assert_eq!(
            lib.summary(&conn).unwrap().total,
            1,
            "no second row inserted"
        );

        // Keeping duplicates still inserts beside the placeholder.
        let report = lib
            .import_paths(
                &mut conn,
                &[src_dir.join("incoming.txt").to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                true,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 1, "{report:?}");
        assert_eq!(lib.summary(&conn).unwrap().total, 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_reports_dot_skips_and_imports_picked_dotfile() {
        let base = std::env::temp_dir().join(format!("darspack-dotimport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("incoming");
        std::fs::create_dir_all(src_dir.join(".hiddendir")).unwrap();
        std::fs::create_dir_all(src_dir.join("sub")).unwrap();
        std::fs::write(src_dir.join(".hidden.txt"), "hidden\n").unwrap();
        std::fs::write(src_dir.join(".hiddendir/inner.txt"), "inner\n").unwrap();
        std::fs::write(src_dir.join("plain.txt"), "plain\n").unwrap();
        std::fs::write(src_dir.join("sub/.nested.txt"), "nested\n").unwrap();
        std::fs::write(src_dir.join("sub/plain2.txt"), "plain2\n").unwrap();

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
        assert_eq!(report.imported.len(), 2);
        assert!(report.failed.is_empty());
        assert_eq!(report.skipped_paths.len(), 3, "{:?}", report.skipped_paths);
        for marker in [".hidden.txt", ".hiddendir", ".nested.txt"] {
            assert!(
                report.skipped_paths.iter().any(|p| p.contains(marker)),
                "skipped paths {:?} must name {marker}",
                report.skipped_paths
            );
        }

        // A dotfile picked directly at the top level imports.
        std::fs::write(src_dir.join(".direct.txt"), "direct\n").unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[src_dir.join(".direct.txt").to_string_lossy().into_owned()],
                Some("1405-1406".to_string()),
                false,
                false,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(lib.summary(&conn).unwrap().total, 3);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_refuses_library_internal_paths() {
        let base =
            std::env::temp_dir().join(format!("darspack-internalimport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib_root = base.join("library");
        let lib = Library::new(lib_root.clone());
        let mut conn = lib.connect().unwrap();
        let external = base.join("notes.txt");
        std::fs::write(&external, "note text\n").unwrap();
        let report = lib
            .import_paths(
                &mut conn,
                &[external.to_string_lossy().into_owned()],
                None,
                false,
                false,
            )
            .unwrap();
        assert_eq!(report.imported.len(), 1);

        // Picking the library folder (or its catalog / stored file)
        // must never ingest its own metadata or stored bytes.
        let stored = lib.list_files(&conn).unwrap()[0].stored_name.clone();
        let report = lib
            .import_paths(
                &mut conn,
                &[
                    lib_root.to_string_lossy().into_owned(),
                    lib_root.join("catalog.db").to_string_lossy().into_owned(),
                    lib_root
                        .join("files")
                        .join(&stored)
                        .to_string_lossy()
                        .into_owned(),
                ],
                None,
                false,
                false,
            )
            .unwrap();
        assert!(report.imported.is_empty(), "{report:?}");
        assert!(report.failed.is_empty());
        assert_eq!(lib.summary(&conn).unwrap().total, 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn import_reports_exact_duplicate_id_and_heals_truncated_bytes() {
        let base = std::env::temp_dir().join(format!("darspack-dupid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("a.txt");
        std::fs::write(&file, "hello world\n").unwrap();
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();

        let first = lib
            .import_paths(
                &mut conn,
                &[file.to_string_lossy().into_owned()],
                None,
                false,
                false,
            )
            .unwrap();
        let first_id = first.imported[0].file_id;
        let stored_name = lib.list_files(&conn).unwrap()[0].stored_name.clone();

        // Exact duplicate reports the id of the row it matched.
        let second = lib
            .import_paths(
                &mut conn,
                &[file.to_string_lossy().into_owned()],
                None,
                false,
                false,
            )
            .unwrap();
        assert_eq!(second.skipped.len(), 1);
        assert_eq!(second.skipped[0].existing_id, Some(first_id));
        assert_eq!(lib.summary(&conn).unwrap().total, 1);

        // A truncated stored file is not a healthy twin: the same
        // bytes heal that row instead of being skipped as a duplicate.
        std::fs::write(base.join("library/files").join(&stored_name), "hel").unwrap();
        let third = lib
            .import_paths(
                &mut conn,
                &[file.to_string_lossy().into_owned()],
                None,
                false,
                false,
            )
            .unwrap();
        assert_eq!(third.imported.len(), 1);
        assert_eq!(third.imported[0].file_id, first_id);
        assert!(third.skipped.is_empty());
        assert_eq!(lib.summary(&conn).unwrap().total, 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn collect_import_files_bounds_walk_depth() {
        let base = std::env::temp_dir().join(format!("darspack-deepimport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let top = base.join("top");
        let mut dir = top.clone();
        for i in 0..40 {
            dir = dir.join(format!("lvl{i}"));
        }
        let deepdir = dir.join("deepdir");
        std::fs::create_dir_all(&deepdir).unwrap();
        std::fs::write(deepdir.join("deep.txt"), "deep\n").unwrap();
        std::fs::write(top.join("top.txt"), "top\n").unwrap();

        let (files, skipped) =
            collect_import_files(&[top.to_string_lossy().into_owned()], &base.join("library"));
        // The shallow file is collected; the file below the depth
        // bound is not, and the cut-off folders are reported.
        assert!(
            files.iter().any(|p| p.ends_with("top.txt")),
            "collected files: {files:?}"
        );
        assert!(
            !files.iter().any(|p| p.ends_with("deep.txt")),
            "deep file past the bound must not be collected: {files:?}"
        );
        assert!(
            !skipped.is_empty(),
            "the depth cut-off must be reported, not dropped silently"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
