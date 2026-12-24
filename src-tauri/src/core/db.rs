//! SQLite schema and connection helpers (پایگاه داده).
//!
//! Exact port of the Python app's `core/db.py`: one normalized schema,
//! `PRAGMA user_version` migrations, WAL mode, foreign keys ON. The
//! catalog file format must stay identical so a Python-created library
//! opens here unchanged (and vice versa). When Python's schema changes,
//! this file changes in the same step — see the compatibility contract
//! in `docs/architecture.md`.

use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// Keep in lockstep with the CHECK constraint on `files.kind`.
pub const ALLOWED_KINDS: [&str; 5] = ["جزوه", "نمونه\u{200C}سوال", "کاربرگ", "تکلیف", "سایر"];

pub const SCHEMA_VERSION: i64 = 3;

/// Activity log rows kept; the oldest are trimmed past this bound.
pub const MAX_ACTIVITY_LOG_ROWS: i64 = 10_000;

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
CREATE INDEX IF NOT EXISTS idx_files_subject   ON files(subject_id);
CREATE INDEX IF NOT EXISTS idx_files_available ON files(available);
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
CREATE INDEX IF NOT EXISTS idx_log_ts ON activity_log(ts);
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

/// The columns every table must carry at SCHEMA_VERSION. Extra
/// columns are tolerated; a missing one means the file is not a
/// catalog this build can safely open or migrate.
const EXPECTED_COLUMNS: &[(&str, &[&str])] = &[
    ("subjects", &["id", "name", "normalized"]),
    ("teachers", &["id", "name", "normalized"]),
    (
        "files",
        &[
            "id",
            "stored_name",
            "original_name",
            "name_norm",
            "size_bytes",
            "sha256",
            "imported_at",
            "subject_id",
            "teacher_id",
            "chapter",
            "lesson",
            "school_year",
            "kind",
            "note",
            "available",
        ],
    ),
    ("tags", &["id", "name", "normalized"]),
    ("file_tags", &["file_id", "tag_id"]),
    ("activity_log", &["id", "ts", "action", "detail"]),
    ("hint_rules", &["token", "subject_id", "hits", "last_used"]),
    ("hint_votes", &["token", "subject_id", "hits", "last_used"]),
    (
        "import_skips",
        &["id", "ts", "sha256", "size_bytes", "original_name"],
    ),
];

/// Read `PRAGMA user_version` and refuse a catalog written by a newer
/// schema than this build understands. Returns the version found.
pub fn check_schema_version(conn: &Connection) -> Result<i64, String> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version > SCHEMA_VERSION {
        return Err(format!(
            "نسخه‌ی پایگاه داده‌ی این کتابخانه ({version}) از نسخه‌ی پشتیبانی‌شده ({SCHEMA_VERSION}) جدیدتر است؛ کتابخانه باز نشد."
        ));
    }
    Ok(version)
}

/// Refuse a catalog missing any expected table column. The one gap a
/// migration fills (`files.lesson`, added at version 1) is tolerated
/// on a pre-version-1 catalog, since `init_schema` adds it on open.
pub fn validate_expected_columns(conn: &Connection) -> Result<(), String> {
    let version = check_schema_version(conn)?;
    let mut missing: Vec<String> = Vec::new();
    for (table, columns) in EXPECTED_COLUMNS {
        let present: Vec<String> = {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .map_err(|e| e.to_string())?;
            let collected = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            collected
        };
        for &column in *columns {
            if *table == "files" && column == "lesson" && version < 1 {
                continue;
            }
            if !present.iter().any(|c| c == column) {
                missing.push(format!("{table}.{column}"));
            }
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "کاتالوگ کتابخانه ناقص است و ستون‌های مورد انتظار را ندارد: {}",
            missing.join(", ")
        ))
    }
}

/// Open the catalog with the same pragmas as the Python app:
/// WAL (readers never block the writer) and foreign keys ON.
/// A catalog from a newer schema is refused before any pragma
/// changes the file.
pub fn connect(db_path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    check_schema_version(&conn)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\nPRAGMA synchronous=FULL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// Open an existing catalog strictly read-only: no file creation, no
/// journal-mode or schema changes, and writes fail. Used to tell a
/// real library folder from any other folder holding a file named
/// `catalog.db` before the app switches to it. A WAL catalog whose
/// recovery files are absent can resist a read-only open; callers
/// surface that as an unreadable catalog.
pub fn open_existing(db_path: &Path) -> Result<Connection, rusqlite::Error> {
    Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// Open an already-existing catalog read-write without creating the
/// file, any table, or a new journal mode. A missing catalog is an
/// error here, so a vanished file can never be silently recreated
/// by opening it. Callers validate the expected columns next.
pub fn open_existing_readwrite(db_path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| e.to_string())?;
    check_schema_version(&conn)?;
    conn.execute_batch(
        "PRAGMA synchronous=FULL;\nPRAGMA foreign_keys=ON;\nPRAGMA busy_timeout=5000;",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// Create all tables if missing, then migrate; safe on every open.
/// A catalog from a newer schema is refused before anything is
/// created or altered.
pub fn init_schema(conn: &mut Connection) -> Result<(), String> {
    // A catalog already at the current version needs no DDL and
    // no migration: running the creation batch again would only
    // rewrite catalog pages on every open. The expected columns
    // are still validated, so a current-version file missing
    // part of the schema refuses instead of being rebuilt.
    if check_schema_version(conn)? == SCHEMA_VERSION {
        return validate_expected_columns(conn);
    }
    if let Err(batch_err) = conn.execute_batch(SCHEMA) {
        // A catalog missing a column the schema batch references
        // (an index on files(sha256), say) stops the batch with a
        // raw SQL message. When missing columns are the cause,
        // name them instead; otherwise surface the batch error.
        validate_expected_columns(conn)?;
        return Err(batch_err.to_string());
    }
    migrate(conn)?;
    // After creation and migration, the catalog must carry every
    // expected column before any caller trusts it.
    validate_expected_columns(conn)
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
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), String> {
    let version = check_schema_version(conn)?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    for target in (version + 1)..=SCHEMA_VERSION {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        if target == 1 && !has_column(&tx, "files", "lesson").map_err(|e| e.to_string())? {
            tx.execute("ALTER TABLE files ADD COLUMN lesson INTEGER", [])
                .map_err(|e| e.to_string())?;
        }
        if target == 2 {
            tx.execute(
                "INSERT OR IGNORE INTO hint_votes(token, subject_id, hits, last_used) \
                 SELECT token, subject_id, hits, last_used FROM hint_rules \
                 WHERE subject_id IS NOT NULL AND hits > 0",
                [],
            )
            .map_err(|e| e.to_string())?;
        }
        if target == 3 {
            tx.execute(
                "CREATE INDEX IF NOT EXISTS idx_files_subject ON files(subject_id)",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "CREATE INDEX IF NOT EXISTS idx_files_available ON files(available)",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "CREATE INDEX IF NOT EXISTS idx_log_ts ON activity_log(ts)",
                [],
            )
            .map_err(|e| e.to_string())?;
            trim_activity_log(&tx).map_err(|e| e.to_string())?;
        }
        tx.execute_batch(&format!("PRAGMA user_version = {target}"))
            .map_err(|e| e.to_string())?;
        log(&tx, "migrate", &format!("schema v{target}")).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Drop the oldest activity rows beyond MAX_ACTIVITY_LOG_ROWS.
fn trim_activity_log(conn: &Connection) -> Result<(), rusqlite::Error> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM activity_log", [], |r| r.get(0))?;
    let excess = count - MAX_ACTIVITY_LOG_ROWS;
    if excess > 0 {
        conn.execute(
            "DELETE FROM activity_log WHERE id IN \
             (SELECT id FROM activity_log ORDER BY id LIMIT ?1)",
            params![excess],
        )?;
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
    trim_activity_log(conn)
}

/// Return the id of the subjects/teachers/tags row `name`, creating it if
/// new. Matching uses the normalized key, so «رياضي» (Arabic ي) finds
/// «ریاضی». `table` is whitelisted — callers only ever pass internal
/// constants, and this closes the SQL-injection question forever.
///
/// The returned row's stored `normalized` value is verified against
/// the requested key before its id is handed back. A hand-edited
/// catalog can hold a row whose display name matches but whose stored
/// key has drifted; returning that row untouched would attach the
/// wrong-key row to a file. Drift is repaired deterministically: the
/// conditional update rewrites only that row's key, and if another
/// row now owns the key, that row is returned instead.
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
    let by_key = format!("SELECT id FROM {table} WHERE normalized = ?1");
    if let Some(id) = conn
        .query_row(&by_key, params![key], |r| r.get::<_, i64>(0))
        .optional()?
    {
        return Ok(Some(id));
    }
    let sql = format!(
        "INSERT INTO {table}(name, normalized) VALUES (?1, ?2) \
         ON CONFLICT(normalized) DO UPDATE SET normalized = {table}.normalized \
         RETURNING id, normalized"
    );
    match conn.query_row(&sql, params![trimmed, key], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    }) {
        Ok((id, stored_key)) if stored_key == key => Ok(Some(id)),
        Ok((id, stored_key)) => {
            // The upsert handed back a row whose key is not the
            // requested one. Repair that row's key conditionally;
            // when the update does not land, the key has meanwhile
            // been taken by the row that owns it now.
            let repaired = conn.execute(
                &format!("UPDATE {table} SET normalized = ?1 WHERE id = ?2 AND normalized = ?3"),
                params![key, id, stored_key],
            )?;
            if repaired == 1 {
                return Ok(Some(id));
            }
            let owner = conn
                .query_row(&by_key, params![key], |r| r.get::<_, i64>(0))
                .optional()?;
            Ok(owner)
        }
        Err(insert_err) => {
            // The insert can still refuse on a display-name conflict
            // when that row's stored key has drifted. Find the row by
            // its exact display name and repair its key with the same
            // conditional update; anything else keeps the insert error.
            let by_name = format!("SELECT id, normalized FROM {table} WHERE name = ?1");
            let existing = conn
                .query_row(&by_name, params![trimmed], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
                .optional()?;
            let Some((id, stored_key)) = existing else {
                return Err(insert_err);
            };
            if stored_key == key {
                return Ok(Some(id));
            }
            let repaired = conn.execute(
                &format!("UPDATE {table} SET normalized = ?1 WHERE id = ?2 AND normalized = ?3"),
                params![key, id, stored_key],
            )?;
            if repaired == 1 {
                return Ok(Some(id));
            }
            let owner = conn
                .query_row(&by_key, params![key], |r| r.get::<_, i64>(0))
                .optional()?;
            Ok(owner)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_db(label: &str) -> (PathBuf, Connection) {
        let dir =
            std::env::temp_dir().join(format!("darspack-dbtest-{}-{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("catalog.db");
        let conn = connect(&path).unwrap();
        (path, conn)
    }

    fn user_version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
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
    fn init_schema_skips_ddl_when_version_is_current() {
        let (_path, mut conn) = temp_db("skipddl");
        init_schema(&mut conn).unwrap();
        assert_eq!(user_version(&conn), SCHEMA_VERSION);
        // With the version already current, a missing index is
        // not recreated: the creation batch does not run again.
        conn.execute("DROP INDEX idx_files_sha", []).unwrap();
        init_schema(&mut conn).unwrap();
        let indexes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'index' AND name = 'idx_files_sha'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexes, 0, "current catalogs skip the creation batch");
    }

    #[test]
    fn get_or_create_matches_by_normalized_key() {
        let (_path, mut conn) = temp_db("getorcreate");
        init_schema(&mut conn).unwrap();
        let a = get_or_create(&conn, "subjects", "ریاضی").unwrap().unwrap();
        let b = get_or_create(&conn, "subjects", "رياضي").unwrap().unwrap(); // Arabic ي
        assert_eq!(a, b);
        let c = get_or_create(&conn, "subjects", "علوم تجربی")
            .unwrap()
            .unwrap();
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
        conn.execute("ALTER TABLE files DROP COLUMN lesson", [])
            .unwrap();
        let subject = get_or_create(&conn, "subjects", "ریاضی").unwrap().unwrap();
        conn.execute(
            "INSERT INTO hint_rules(token, subject_id, hits, last_used) \
             VALUES (?1, ?2, ?3, ?4)",
            params!["ریاضی", subject, 2_i64, "2026-01-01T00:00:00"],
        )
        .unwrap();
        assert_eq!(user_version(&conn), 0);

        init_schema(&mut conn).unwrap();
        assert_eq!(user_version(&conn), SCHEMA_VERSION);
        assert!(has_column(&conn, "files", "lesson").unwrap());
        let votes: i64 = conn
            .query_row("SELECT COUNT(*) FROM hint_votes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(votes, 1);
        for index in ["idx_files_subject", "idx_files_available", "idx_log_ts"] {
            let found: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    params![index],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "migration creates {index}");
        }
        let migrations: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM activity_log WHERE action = 'migrate'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(migrations, SCHEMA_VERSION);
    }

    #[test]
    fn log_trims_oldest_rows_to_the_bounded_size() {
        let (_path, mut conn) = temp_db("logtrim");
        init_schema(&mut conn).unwrap();
        conn.execute_batch("DELETE FROM activity_log").unwrap();
        conn.execute(
            "INSERT INTO activity_log(ts, action, detail) \
             WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < ?1) \
             SELECT '2026-01-01T00:00:00', 'fill', '' FROM seq",
            params![MAX_ACTIVITY_LOG_ROWS + 5],
        )
        .unwrap();
        log(&conn, "after", "").unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM activity_log", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, MAX_ACTIVITY_LOG_ROWS);
        let last: String = conn
            .query_row(
                "SELECT action FROM activity_log ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(last, "after");
        let fill: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM activity_log WHERE action = 'fill'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fill, MAX_ACTIVITY_LOG_ROWS - 1, "oldest rows were trimmed");
    }

    #[test]
    fn newer_schema_version_is_refused_with_clear_message() {
        let (path, mut conn) = temp_db("newerversion");
        init_schema(&mut conn).unwrap();
        let newer = SCHEMA_VERSION + 97;
        conn.execute_batch(&format!("PRAGMA user_version = {newer};"))
            .unwrap();
        let expected = newer.to_string();
        let err = check_schema_version(&conn).unwrap_err();
        assert!(
            err.contains(&expected),
            "message names the found version: {err}"
        );
        let err = init_schema(&mut conn).unwrap_err();
        assert!(
            err.contains(&expected),
            "message names the found version: {err}"
        );
        let err = connect(&path).unwrap_err();
        assert!(
            err.contains(&expected),
            "message names the found version: {err}"
        );
    }

    #[test]
    fn expected_columns_pass_on_current_schema_and_flag_gaps() {
        let (_path, mut conn) = temp_db("expectedcols");
        init_schema(&mut conn).unwrap();
        validate_expected_columns(&conn).unwrap();
        conn.execute("ALTER TABLE files DROP COLUMN lesson", [])
            .unwrap();
        let err = validate_expected_columns(&conn).unwrap_err();
        assert!(
            err.contains("files.lesson"),
            "message names the missing column: {err}"
        );
        // A pre-version-1 catalog missing only that column is the
        // shape the version-1 migration step fills in.
        conn.execute_batch("PRAGMA user_version = 0;").unwrap();
        validate_expected_columns(&conn).unwrap();
    }

    #[test]
    fn expected_columns_flag_a_catalog_without_tables() {
        let (_path, conn) = temp_db("expectedcolsempty");
        let err = validate_expected_columns(&conn).unwrap_err();
        assert!(err.contains("files.id"), "message lists gaps: {err}");
        assert!(
            err.contains("hint_votes.token"),
            "message lists gaps: {err}"
        );
    }

    #[test]
    fn open_existing_is_truly_read_only() {
        let (path, mut conn) = temp_db("readonlyexisting");
        init_schema(&mut conn).unwrap();
        drop(conn);
        let read_conn = open_existing(&path).unwrap();
        let write = read_conn.execute(
            "INSERT INTO activity_log(ts, action, detail) VALUES ('t', 'x', '')",
            [],
        );
        assert!(write.is_err(), "read-only open must refuse writes");
        drop(read_conn);
        let missing = path.with_file_name("absent-catalog.db");
        assert!(open_existing(&missing).is_err());
        assert!(!missing.exists(), "read-only open creates nothing");
    }

    #[test]
    fn get_or_create_repairs_drifted_normalized_key() {
        let (_path, mut conn) = temp_db("driftedkey");
        init_schema(&mut conn).unwrap();
        // A hand-edited catalog row: the display name matches, but
        // the stored match key has drifted away from it.
        conn.execute(
            "INSERT INTO subjects(name, normalized) VALUES (?1, ?2)",
            params!["ریاضی", "drifted-value"],
        )
        .unwrap();
        let drifted_id = conn.last_insert_rowid();

        let found = get_or_create(&conn, "subjects", "ریاضی").unwrap().unwrap();
        assert_eq!(
            found, drifted_id,
            "the drifted row is repaired, not duplicated"
        );
        let stored_key: String = conn
            .query_row(
                "SELECT normalized FROM subjects WHERE id = ?1",
                params![found],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_key, super::super::normalize::match_key("ریاضی"));
        // The Arabic-letter spelling now resolves to the same row.
        let arabic = get_or_create(&conn, "subjects", "رياضي").unwrap().unwrap();
        assert_eq!(arabic, drifted_id);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM subjects", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn open_existing_readwrite_never_creates_a_missing_catalog() {
        let (path, _conn) = temp_db("readwriteexisting");
        let missing = path.with_file_name("absent-readwrite.db");
        assert!(open_existing_readwrite(&missing).is_err());
        assert!(!missing.exists(), "a refused open creates nothing");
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
