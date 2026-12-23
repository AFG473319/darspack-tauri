//! Library statistics (آمار کتابخانه): one definition of the numbers
//! behind the desktop stats view and the MCP tool — same queries as the
//! Python app's `core/stats.py`, so the figures can never drift.

use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub file_count: i64,
    pub total_bytes: i64,
    pub dedup_bytes_saved: i64,
    pub unclassified_count: i64,
    pub per_subject: Vec<(String, i64)>,
    pub per_kind: Vec<(String, i64)>,
}

pub fn library_stats(conn: &Connection) -> Result<Stats, String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.name, COUNT(*) FROM files f JOIN subjects s \
             ON s.id = f.subject_id GROUP BY s.name ORDER BY COUNT(*) DESC",
        )
        .map_err(|e| e.to_string())?;
    let per_subject = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    let mut stmt = conn
        .prepare(
            "SELECT kind, COUNT(*) FROM files WHERE kind IS NOT NULL \
             GROUP BY kind ORDER BY COUNT(*) DESC",
        )
        .map_err(|e| e.to_string())?;
    let per_kind = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    let (file_count, total_bytes): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM files",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    let dedup_bytes_saved: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM import_skips",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let unclassified_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE subject_id IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    Ok(Stats {
        file_count,
        total_bytes,
        dedup_bytes_saved,
        unclassified_count,
        per_subject,
        per_kind,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    pub id: i64,
    pub ts: String,
    pub action: String,
    pub detail: String,
}

/// The activity log (تاریخچه), newest first, with a bounded cap.
pub fn activity_history(conn: &Connection, limit: i64) -> Result<Vec<ActivityEntry>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, ts, action, COALESCE(detail, '') FROM activity_log \
             ORDER BY id DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit], |r| {
            Ok(ActivityEntry {
                id: r.get(0)?,
                ts: r.get(1)?,
                action: r.get(2)?,
                detail: r.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

/// Action keys get their Persian labels in the frontend; this returns
/// the distinct keys present so the UI can label unknown ones honestly.
pub fn known_actions() -> HashMap<&'static str, &'static str> {
    [
        ("import", "افزودن فایل"),
        ("import_package", "وارد کردن بسته"),
        ("web_upload", "آپلود از گوشی"),
        ("edit", "ویرایش جزئیات"),
        ("mcp_classify", "دسته‌بندی توسط عامل"),
        ("mcp_export", "خروجی بسته"),
        ("mcp_backup", "پشتیبان"),
        ("delete", "انتقال به زباله"),
        ("delete_to_trash", "انتقال به زباله"),
        ("restore", "بازیابی از زباله"),
        ("restore_from_trash", "بازیابی از زباله"),
        ("delete_trash", "حذف دائمی"),
        ("purge_trash", "حذف دائمی"),
        ("empty_trash", "تخلیه‌ی زباله"),
        ("heal", "بازیابی فایل گم‌شده"),
        ("sweep", "پاک‌سازی فایل‌های بی‌مرجع"),
        ("sync_meta", "همگام‌سازی فراداده"),
        ("seed_sample", "کتابخانه‌ی نمونه"),
        ("migrate", "بهروزرسانی پایگاه داده"),
        ("sweep_skip", "تاخیر در پاکسازی"),
    ]
    .into_iter()
    .collect()
}
