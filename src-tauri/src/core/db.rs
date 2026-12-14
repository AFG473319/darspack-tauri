//! SQLite schema and connection helpers (پایگاه داده).
//!
//! Exact port of the Python app's `core/db.py`: one normalized schema,
//! `PRAGMA user_version` migrations, WAL mode, foreign keys ON. The
//! catalog file format must stay identical so a Python-created library
//! opens here unchanged (and vice versa). When Python's schema changes,
//! this file changes in the same step — see the compatibility contract
//! in `docs/architecture.md`.

use rusqlite::{params, Connection};
use std::path::Path;

/// Keep in lockstep with the CHECK constraint on `files.kind`.
pub const ALLOWED_KINDS: [&str; 5] = [
    "جزوه",
    "نمونه\u{200C}سوال",
    "کاربرگ",
    "تکلیف",
    "سایر",
];

pub const SCHEMA_VERSION: i64 = 2;

/// Map user/import kind text to a canonical kind, or None.
/// Accepts Arabic letters / space vs ZWNJ («نمونه سوال» → «نمونه‌سوال»)
/// so inputs never crash SQLite's CHECK constraint.
pub fn resolve_kind(kind: &str) -> Option<&'static str> {
    let text = kind.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(allowed) = ALLOWED_KINDS.iter().find(|a| **a == text) {
        return Some(allowed);
    }
    let key = super::normalize::match_key(text);
    ALLOWED_KINDS
        .iter()
        .find(|a| super::normalize::match_key(a) == key)
        .copied()
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS subjects (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,          -- display name, e.g. «ریاضی»
  normalized  TEXT NOT NULL UNIQUE           -- match key
);
CREATE TABLE IF NOT EXISTS teachers (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL,
  normalized  TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS files (
  id            INTEGER PRIMARY KEY,
  stored_name   TEXT NOT NULL DEFAULT '',    -- real name in files/, e.g. 000123.pdf
  original_name TEXT NOT NULL,               -- as imported, never altered
  name_norm     TEXT NOT NULL,               -- match key of original_name
  size_bytes    INTEGER NOT NULL,
  sha256        TEXT NOT NULL,               -- content hash; the dedup key
  imported_at   TEXT NOT NULL,               -- ISO datetime
  subject_id    INTEGER REFERENCES subjects(id),
  teacher_id    INTEGER REFERENCES teachers(id),
  chapter       INTEGER,                     -- فصل, nullable
  lesson        INTEGER,                     -- درس, nullable — separate from فصل
  school_year   TEXT,                        -- «1405-1406»
  kind          TEXT CHECK (kind IN ('جزوه','نمونه‌سوال','کاربرگ','تکلیف','سایر')),
  note          TEXT DEFAULT '',
  available     INTEGER NOT NULL DEFAULT 1   -- 1 = present in files/
);
CREATE INDEX IF NOT EXISTS idx_files_sha       ON files(sha256);
CREATE INDEX IF NOT EXISTS idx_files_name_norm ON files(name_norm);
CREATE TABLE IF NOT EXISTS tags (
  id         INTEGER PRIMARY KEY,
  name       TEXT NOT NULL,
  normalized TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS file_tags (
  file_id INTEGER REFERENCES files(id) ON DELETE CASCADE,
  tag_id  INTEGER REFERENCES tags(id)  ON DELETE CASCADE,
  PRIMARY KEY (file_id, tag_id)
);
CREATE TABLE IF NOT EXISTS activity_log (
  id     INTEGER PRIMARY KEY,
  ts     TEXT NOT NULL,
  action TEXT NOT NULL,                      -- import / export / verify / share …
  detail TEXT DEFAULT ''
);
CREATE TABLE IF NOT EXISTS hint_rules (
  token      TEXT PRIMARY KEY,
  subject_id INTEGER REFERENCES subjects(id),
  hits       INTEGER NOT NULL DEFAULT 0,     -- fires only at hits >= 2
  last_used  TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hint_votes (
  token      TEXT NOT NULL,
  subject_id INTEGER NOT NULL REFERENCES subjects(id) ON DELETE CASCADE,
  hits       INTEGER NOT NULL DEFAULT 0,
  last_used  TEXT NOT NULL,
  PRIMARY KEY (token, subject_id)
);
CREATE TABLE IF NOT EXISTS import_skips (
  id            INTEGER PRIMARY KEY,
  ts            TEXT NOT NULL,
  sha256        TEXT NOT NULL,
  size_bytes    INTEGER NOT NULL,
  original_name TEXT NOT NULL
);
"#;

/// Open the catalog with the same pragmas as the Python app:
/// WAL (readers never block the writer) and foreign keys ON.
pub fn connect(db_path: &Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;",
    )?;
    Ok(conn)
}

/// Open an existing catalog for read-only checks (no file creation, no
/// journal-mode or schema changes). Used to tell a real library folder
/// from any other folder holding a file named `catalog.db` before the
/// app switches to it.
pub fn open_existing(db_path: &Path) -> Result<Connection, rusqlite::Error> {
    Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
}

/// Create all tables if missing, then migrate; safe on every open.
pub fn init_schema(conn: &mut Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(SCHEMA)?;
    migrate(conn)
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, rusqlite::Error> {
    // `table` is always an internal constant at our call sites.
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Bring an existing catalog up to SCHEMA_VERSION, one ordered step at a
/// time, each in its own transaction. Steps are column-guarded so they
/// are safe on both fresh installs and old catalogs.
fn migrate(conn: &mut Connection) -> Result<(), rusqlite::Error> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    for target in (version + 1)..=SCHEMA_VERSION {
        let tx = conn.transaction()?;
        if target == 1 && !has_column(&tx, "files", "lesson")? {
            tx.execute("ALTER TABLE files ADD COLUMN lesson INTEGER", [])?;
        }
        if target == 2 {
            tx.execute(
                "INSERT OR IGNORE INTO hint_votes(token, subject_id, hits, last_used) \
                 SELECT token, subject_id, hits, last_used FROM hint_rules \
                 WHERE subject_id IS NOT NULL AND hits > 0",
                [],
            )?;
        }
        tx.execute_batch(&format!("PRAGMA user_version = {target}"))?;
        log(&tx, "migrate", &format!("schema v{target}"))?;
        tx.commit()?;
    }
    Ok(())
}

/// Append one row to the user-activity log (فعالیت‌های کاربر).
pub fn log(conn: &Connection, action: &str, detail: &str) -> Result<(), rusqlite::Error> {
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    conn.execute(
        "INSERT INTO activity_log(ts, action, detail) VALUES (?1, ?2, ?3)",
        params![now, action, detail],
    )?;
    Ok(())
}

/// Return the id of the subjects/teachers/tags row `name`, creating it if
/// new. Matching uses the normalized key, so «رياضي» (Arabic ي) finds
/// «ریاضی». `table` is whitelisted — callers only ever pass internal
/// constants, and this closes the SQL-injection question forever.
/// One atomic upsert: the conflict branch rewrites the value it already
/// has, so `RETURNING` always hands back the existing row's id.
pub fn get_or_create(
    conn: &Connection,
    table: &str,
    name: &str,
) -> Result<Option<i64>, rusqlite::Error> {
    if !matches!(table, "subjects" | "teachers" | "tags") {
        return Ok(None);
    }
    let key = super::normalize::match_key(name);
    let trimmed = name.trim();
    if key.is_empty() || trimmed.is_empty() {
        return Ok(None);
    }
    let sql = format!(
        "INSERT INTO {table}(name, normalized) VALUES (?1, ?2) \
         ON CONFLICT DO UPDATE SET normalized = {table}.normalized \
         RETURNING id"
    );
    let id: i64 = conn.query_row(&sql, params![trimmed, key], |r| r.get(0))?;
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_db(label: &str) -> (PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!(
            "darspack-dbtest-{}-{}",
            std::process::id(),
            label
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("catalog.db");
        let conn = connect(&path).unwrap();
        (path, conn)
    }

    fn user_version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn fresh_catalog_gets_current_schema() {
        let (_path, mut conn) = temp_db("fresh");
        init_schema(&mut conn).unwrap();
        assert_eq!(user_version(&conn), SCHEMA_VERSION);
        // idempotent: a second open changes nothing
        init_schema(&mut conn).unwrap();
        assert_eq!(user_version(&conn), SCHEMA_VERSION);
    }

    #[test]
    fn get_or_create_matches_by_normalized_key() {
        let (_path, mut conn) = temp_db("getorcreate");
        init_schema(&mut conn).unwrap();
        let a = get_or_create(&conn, "subjects", "ریاضی").unwrap().unwrap();
        let b = get_or_create(&conn, "subjects", "رياضي").unwrap().unwrap(); // Arabic ي
        assert_eq!(a, b);
        let c = get_or_create(&conn, "subjects", "علوم تجربی").unwrap().unwrap();
        assert_ne!(a, c);
        assert_eq!(get_or_create(&conn, "subjects", "   ").unwrap(), None);
        assert_eq!(get_or_create(&conn, "files", "x").unwrap(), None); // not whitelisted
    }

    #[test]
    fn file_row_with_tags_round_trips() {
        let (_path, mut conn) = temp_db("roundtrip");
        init_schema(&mut conn).unwrap();
        let subject = get_or_create(&conn, "subjects", "ریاضی").unwrap().unwrap();
        conn.execute(
            "INSERT INTO files(original_name, name_norm, size_bytes, sha256, imported_at, \
             subject_id, chapter, lesson, school_year, kind, note) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                "جزوه ریاضی فصل ۲.txt",
                super::super::normalize::match_key("جزوه ریاضی فصل ۲.txt"),
                18432_i64,
                "a1".repeat(32),
                "2026-09-23T08:30:00",
                subject,
                2_i64,
                3_i64,
                "1404-1405",
                "جزوه",
                "نکته",
            ],
        )
        .unwrap();
        let file_id = conn.last_insert_rowid();
        let tag = get_or_create(&conn, "tags", "مهم").unwrap().unwrap();
        conn.execute(
            "INSERT INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
            params![file_id, tag],
        )
        .unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM file_tags ft JOIN files f ON f.id = ft.file_id \
                 WHERE f.subject_id = ?1",
                params![subject],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn old_catalog_migrates_step_by_step() {
        let (_path, mut conn) = temp_db("migrate");
        // Build an old (v0) catalog shape by hand: schema without `lesson`,
        // user_version left at 0, one legacy hint rule.
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute("ALTER TABLE files DROP COLUMN lesson", []).unwrap();
        let subject = get_or_create(&conn, "subjects", "ریاضی").unwrap().unwrap();
        conn.execute(
            "INSERT INTO hint_rules(token, subject_id, hits, last_used) \
             VALUES (?1, ?2, ?3, ?4)",
            params!["ریاضی", subject, 2_i64, "2026-01-01T00:00:00"],
        )
        .unwrap();
        assert_eq!(user_version(&conn), 0);

        init_schema(&mut conn).unwrap();
        assert_eq!(user_version(&conn), 2);
        assert!(has_column(&conn, "files", "lesson").unwrap());
        let votes: i64 = conn
            .query_row("SELECT COUNT(*) FROM hint_votes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(votes, 1);
    }

    #[test]
    fn resolve_kind_accepts_typing_variants() {
        assert_eq!(resolve_kind("جزوه"), Some("جزوه"));
        assert_eq!(resolve_kind("نمونه سوال"), Some("نمونه\u{200C}سوال"));
        assert_eq!(resolve_kind("نمونه\u{200C}سوال"), Some("نمونه\u{200C}سوال"));
        assert_eq!(resolve_kind("  کاربرگ  "), Some("کاربرگ"));
        assert_eq!(resolve_kind("چیز نامعتبر"), None);
        assert_eq!(resolve_kind(""), None);
    }
}
