//! Tauri command handlers — thin wrappers over the core.
//!
//! Each command opens the default library fresh (stateless per call,
//! see `docs/architecture.md`), so there is no long-lived connection to
//! manage and no hidden state between calls. Argument names arrive
//! camelCase from JavaScript and map to these snake_case parameters.

use serde::Serialize;

use crate::core::library::{FileRow, Library, LibrarySummary, TrashEntry, UpdateMeta};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub library_path: String,
    pub platform: String,
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        library_path: Library::default_library()
            .root()
            .to_string_lossy()
            .into_owned(),
        platform: std::env::consts::OS.to_string(),
    }
}

/// Open (creating if needed) the default library and return its summary.
#[tauri::command]
pub fn open_library() -> Result<LibrarySummary, String> {
    let lib = Library::default_library();
    let conn = lib.connect()?;
    lib.summary(&conn)
}

#[tauri::command]
pub fn list_files() -> Result<Vec<FileRow>, String> {
    let lib = Library::default_library();
    let conn = lib.connect()?;
    lib.list_files(&conn)
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn update_file_meta(
    file_id: i64,
    subject_name: String,
    chapter: Option<i64>,
    lesson: Option<i64>,
    kind: Option<String>,
    school_year: Option<String>,
    note: String,
    tags: Vec<String>,
) -> Result<FileRow, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.update_meta(
        &mut conn,
        &UpdateMeta {
            file_id,
            subject_name,
            chapter,
            lesson,
            kind,
            school_year,
            note,
            tags,
        },
    )
}

#[tauri::command]
pub fn seed_sample_library() -> Result<LibrarySummary, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.seed_sample(&mut conn)?;
    lib.summary(&conn)
}

#[tauri::command]
pub fn list_trash() -> Vec<TrashEntry> {
    Library::default_library().list_trash()
}

#[tauri::command]
pub fn import_files(
    paths: Vec<String>,
    school_year: Option<String>,
) -> Result<crate::core::library::ImportReport, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.import_paths(&mut conn, &paths, school_year)
}

#[tauri::command]
pub fn delete_files(ids: Vec<i64>) -> Result<usize, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.delete_files(&mut conn, &ids)
}

#[tauri::command]
pub fn restore_trash(trash_names: Vec<String>) -> Result<usize, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.restore_trash(&mut conn, &trash_names)
}

#[tauri::command]
pub fn purge_trash(trash_names: Vec<String>) -> Result<usize, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.purge_trash(&mut conn, &trash_names)
}

#[tauri::command]
pub fn empty_trash() -> Result<usize, String> {
    let lib = Library::default_library();
    let mut conn = lib.connect()?;
    lib.empty_trash(&mut conn)
}
