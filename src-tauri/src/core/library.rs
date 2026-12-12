//! Library (کتابخانه): paths, open/create, file queries, sample seeding.
//!
//! The library layout is the Python app's, byte for byte: a root folder
//! holding `catalog.db` and `files/000NNN.<ext>` (flat — the catalog is
//! the organization, not folder trees), with `files/.trash/` +
//! `files/.trash_meta/` for deleted files. Default root:
//! `~/Documents/DarsPackLibrary`, with the same Linux XDG rules as the
//! Python app (`paths.py`).
//!
//! Commands are stateless per call (see `docs/architecture.md`): every
//! operation opens the catalog, ensures the schema, runs, and closes.

use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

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
            entries.push(TrashEntry {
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
        home.join("Documents").join("DarsPackLibrary")
    }
    #[cfg(not(windows))]
    {
        if let Some(docs) = xdg_documents_dir(&home) {
            return docs.join("DarsPackLibrary");
        }
        let documents = home.join("Documents");
        if documents.is_dir() {
            return documents.join("DarsPackLibrary");
        }
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"));
        data_home.join("DarsPackLibrary")
    }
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
}
