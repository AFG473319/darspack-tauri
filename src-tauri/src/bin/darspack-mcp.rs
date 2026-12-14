//! darspack-mcp — headless MCP server (JSON-RPC 2.0 over stdio).
//!
//! Port of the Python app's `darspack.mcp` server: zero UI, one
//! long-lived catalog connection, line-delimited JSON-RPC on
//! stdin/stdout. Compatible with OpenCode, Claude Desktop, Cursor and
//! any MCP client. Logs never touch stdout — a stray non-JSON line
//! would make most clients drop the connection.
//!
//! CLI: `darspack-mcp [library] [--library PATH] [--selftest]
//! [--print-config [--format mcp|opencode]] [--print-agent-prompt]
//! [--version]`

use darspack_lib::core::db;
use darspack_lib::core::library::{hash_file, Library};
use darspack_lib::core::mcp_launch::{
    build_agent_prompt, build_mcp_config, build_opencode_config, McpLaunch,
};
use darspack_lib::core::normalize::match_key;
use darspack_lib::core::package;
use darspack_lib::core::pdftext;
use darspack_lib::core::schoolyear::jalali_from_gregorian;
use darspack_lib::core::search;
use darspack_lib::core::settings::{platform_config_dir, AppSettings};
use darspack_lib::core::suggest;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

const PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] = [
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

const INSTRUCTIONS: &str = "DarsPack is the user's local, offline Persian library of school materials. Start with darspack_get_stats, then use darspack_get_unclassified_files as the work queue. Read darspack_preview_file before choosing a subject; never invent one, and call darspack_add_subject first if it is missing. Duplicates and conflicts are flagged, never merged or deleted; trash is reversible and permanent deletion stays in the GUI. Persian text is normalized automatically (ي/ی, ك/ک, ZWNJ, Persian and Latin digits). Reply in Persian.";

const READ_ONLY_TOOLS: [&str; 8] = [
    "darspack_list_subjects",
    "darspack_get_unclassified_files",
    "darspack_search_files",
    "darspack_preview_file",
    "darspack_list_trash",
    "darspack_check_duplicates",
    "darspack_verify_package",
    "darspack_get_stats",
];

const LIMIT_MIN: i64 = 1;
const LIMIT_MAX: i64 = 200;
const MAX_CHARS_MIN: i64 = 100;
const MAX_CHARS_MAX: i64 = 10_000;

// --- small helpers -------------------------------------------------------------

fn err_obj(message: &str) -> Value {
    json!({ "error": message })
}

fn clamp_int(value: Option<&Value>, default: i64, lo: i64, hi: i64) -> i64 {
    let n = match value {
        Some(Value::Number(num)) => num
            .as_i64()
            .or_else(|| num.as_f64().map(|f| f as i64)),
        _ => None,
    };
    match n {
        Some(n) => n.clamp(lo, hi),
        None => default,
    }
}

/// Agent-supplied file id: a JSON number (bool rejected), truncated
/// like Python's int().
fn parse_file_id(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(num)) => num
            .as_i64()
            .or_else(|| num.as_f64().map(|f| f as i64)),
        _ => None,
    }
}

fn is_valid_chapter_lesson(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Number(num)) => num
            .as_i64()
            .map_or(false, |n| (1..=40).contains(&n)),
        _ => false,
    }
}

fn value_to_loose_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(num)) => num.to_string(),
        _ => String::new(),
    }
}

// --- tool registry --------------------------------------------------------------

fn tools_schema() -> Vec<Value> {
    vec![
        json!({
            "name": "darspack_list_subjects",
            "description": "Get all school subjects (درس‌ها) currently registered in DarsPack.",
            "inputSchema": {"type": "object", "properties": {}},
        }),
        json!({
            "name": "darspack_add_subject",
            "description": "Add a new school subject to the catalog if it does not already exist.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Subject name in Persian (e.g. «هندسه», «فیزیک»)"}
                },
                "required": ["name"],
            },
        }),
        json!({
            "name": "darspack_get_unclassified_files",
            "description": "List files in DarsPack that are still unclassified (missing subject) and need categorization.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "description": "Maximum number of files to return (default 50)", "default": 50}
                },
            },
        }),
        json!({
            "name": "darspack_search_files",
            "description": "Search files in DarsPack catalog using Persian-normalized queries and optional filters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query text"},
                    "subject": {"type": "string", "description": "Filter by subject name"},
                    "kind": {"type": "string", "enum": ["جزوه", "نمونه‌سوال", "کاربرگ", "تکلیف", "سایر"], "description": "Material kind"},
                    "limit": {"type": "integer", "default": 20},
                },
            },
        }),
        json!({
            "name": "darspack_preview_file",
            "description": "Extract text snippet and metadata preview from a stored DarsPack file to determine its subject/chapter/kind.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_id": {"type": "integer", "description": "The file ID in DarsPack"},
                    "max_chars": {"type": "integer", "default": 1500},
                },
                "required": ["file_id"],
            },
        }),
        json!({
            "name": "darspack_classify_file",
            "description": "Classify or update metadata for a file in DarsPack (subject, chapter, lesson, kind, school_year, tags, note).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_id": {"type": "integer", "description": "The file ID to classify"},
                    "subject": {"type": "string", "description": "Subject name in Persian (e.g. «ریاضی»)"},
                    "chapter": {"type": ["integer", "null"], "description": "Chapter number (فصل, 1..40)"},
                    "lesson": {"type": ["integer", "null"], "description": "Lesson number (درس, 1..40)"},
                    "kind": {"type": "string", "enum": ["جزوه", "نمونه‌سوال", "کاربرگ", "تکلیف", "سایر"], "description": "Material type"},
                    "school_year": {"type": ["string", "null"], "description": "Jalali school year, e.g. «1405-1406»"},
                    "tags": {"type": "array", "items": {"type": "string"}, "description": "Tags list (e.g. ['نوبت اول', 'نهایی'])"},
                    "note": {"type": ["string", "null"], "description": "Additional note"},
                },
                "required": ["file_id", "subject"],
            },
        }),
        json!({
            "name": "darspack_batch_classify",
            "description": "Classify multiple files at once.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file_id": {"type": "integer"},
                                "subject": {"type": "string"},
                                "chapter": {"type": ["integer", "null"]},
                                "lesson": {"type": ["integer", "null"]},
                                "kind": {"type": "string"},
                                "school_year": {"type": ["string", "null"]},
                                "tags": {"type": "array", "items": {"type": "string"}},
                            },
                            "required": ["file_id", "subject"],
                        },
                    }
                },
                "required": ["items"],
            },
        }),
        json!({
            "name": "darspack_import_file",
            "description": "Import an external file from disk into DarsPack's managed library.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Absolute path to source file"},
                    "keep_duplicate": {"type": "boolean", "default": false, "description": "If true, imports even if hash is duplicate"},
                },
                "required": ["path"],
            },
        }),
        json!({
            "name": "darspack_trash_file",
            "description": "Move a file from active catalog to .trash (safe delete, preserves original and sidecar metadata).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_id": {"type": "integer", "description": "The file ID in DarsPack"}
                },
                "required": ["file_id"],
            },
        }),
        json!({
            "name": "darspack_list_trash",
            "description": "List all files currently in the .trash folder with their preserved metadata.",
            "inputSchema": {"type": "object", "properties": {}},
        }),
        json!({
            "name": "darspack_restore_trash_file",
            "description": "Restore a deleted file from .trash back into the active catalog with its tags and metadata.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "trash_name": {"type": "string", "description": "The trash filename (from darspack_list_trash)"}
                },
                "required": ["trash_name"],
            },
        }),
        json!({
            "name": "darspack_check_duplicates",
            "description": "Detect exact duplicate groups (R1) and version conflicts (R2: same name, different content).",
            "inputSchema": {"type": "object", "properties": {}},
        }),
        json!({
            "name": "darspack_export_package",
            "description": "Export selected files as a portable, standalone .zip درس‌پک package with manifest.json and offline index.html.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_ids": {"type": "array", "items": {"type": "integer"}, "description": "List of file IDs to include in the package"},
                    "output_path": {"type": "string", "description": "Absolute output path for the .zip file"},
                },
                "required": ["file_ids", "output_path"],
            },
        }),
        json!({
            "name": "darspack_verify_package",
            "description": "Verify integrity and completeness of a .zip درس‌پک package against its manifest.json.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "package_path": {"type": "string", "description": "Absolute path to the .zip package"}
                },
                "required": ["package_path"],
            },
        }),
        json!({
            "name": "darspack_backup_library",
            "description": "Create a full library backup ZIP containing the database snapshot (catalog.db) and all stored files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "output_dir": {"type": "string", "description": "Directory to save the backup ZIP. If omitted, uses Desktop/user home."}
                },
            },
        }),
        json!({
            "name": "darspack_get_stats",
            "description": "Get overall library statistics: file counts, total size, dedup bytes saved, breakdown by subject and kind.",
            "inputSchema": {"type": "object", "properties": {}},
        }),
    ]
}

// --- preview extraction (port of mcp/extractor.py) ------------------------------

fn decode_capped_text(raw: &[u8], capped: bool) -> String {
    let bytes: &[u8] = if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &raw[3..]
    } else {
        raw
    };
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(e) => {
            let valid = e.valid_up_to();
            if capped && valid >= bytes.len().saturating_sub(3) {
                String::from_utf8_lossy(&bytes[..valid]).into_owned()
            } else {
                bytes.iter().map(|b| *b as char).collect()
            }
        }
    }
}

fn extract_preview(path: &Path, max_chars: usize) -> String {
    if !path.is_file() {
        return format!("[Error: File not found: {}]", path.display());
    }
    let suffix = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if [".txt", ".md", ".csv", ".json", ".log"].contains(&suffix.as_str()) {
        let Ok(mut file) = std::fs::File::open(path) else {
            return "[Error reading text file: open failed]".to_string();
        };
        let mut raw: Vec<u8> = Vec::new();
        if file.take(1024 * 1024).read_to_end(&mut raw).is_err() {
            return "[Error reading text file]".to_string();
        }
        let capped = raw.len() == 1024 * 1024;
        let text = decode_capped_text(&raw, capped);
        let trimmed = text.trim();
        let mut snippet: String = trimmed.chars().take(max_chars).collect();
        if trimmed.chars().count() > max_chars || capped {
            snippet.push_str("\n... [truncated]");
        }
        return snippet;
    }

    if suffix == ".pdf" {
        let Ok(mut file) = std::fs::File::open(path) else {
            return "[Error reading PDF: open failed]".to_string();
        };
        let mut data: Vec<u8> = Vec::new();
        if file.take(8 * 1024 * 1024).read_to_end(&mut data).is_err() {
            return "[Error reading PDF]".to_string();
        }
        let full = pdftext::stream_text(&data, max_chars);
        if !full.is_empty() {
            if full.chars().count() > max_chars {
                let cut: String = full.chars().take(max_chars).collect();
                return format!("{cut}\n... [truncated]");
            }
            return full;
        }
        let size_kb = path
            .metadata()
            .map(|m| format!("{:.1}", m.len() as f64 / 1024.0))
            .unwrap_or_else(|_| "0.0".to_string());
        return format!(
            "[PDF: {file_name}, Size: {size_kb} KB. No plain text stream extracted - file may contain scanned images or custom font encodings.]"
        );
    }

    let size_kb = path
        .metadata()
        .map(|m| format!("{:.1}", m.len() as f64 / 1024.0))
        .unwrap_or_else(|_| "0.0".to_string());
    let type_name = if suffix.is_empty() { "unknown" } else { suffix.as_str() };
    format!(
        "[File: {file_name}, Type: {type_name}, Size: {size_kb} KB. Direct text extraction not supported without external parser.]"
    )
}

// --- server -----------------------------------------------------------------------

pub struct McpServer {
    root: PathBuf,
    conn: Option<Connection>,
}

impl McpServer {
    pub fn new(root: PathBuf) -> Self {
        McpServer { root, conn: None }
    }

    fn conn(&mut self) -> Result<&mut Connection, String> {
        if self.conn.is_none() {
            let lib = Library::new(self.root.clone());
            self.conn = Some(lib.connect()?);
        }
        Ok(self.conn.as_mut().unwrap())
    }

    fn lib(&self) -> Library {
        Library::new(self.root.clone())
    }

    fn files_dir(&self) -> PathBuf {
        self.root.join("files")
    }

    // --- tools ---

    fn tool_list_subjects(&mut self) -> Result<Value, String> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare("SELECT id, name FROM subjects ORDER BY name")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?}))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(json!({ "subjects": rows }))
    }

    fn tool_add_subject(&mut self, args: &Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            return Ok(err_obj("Subject name cannot be empty"));
        }
        let conn = self.conn()?;
        let id = db::get_or_create(conn, "subjects", &name)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "could not create subject".to_string())?;
        Ok(json!({"id": id, "name": name, "status": "ok"}))
    }

    fn tool_get_unclassified_files(&mut self, args: &Value) -> Result<Value, String> {
        let limit = clamp_int(args.get("limit"), 50, LIMIT_MIN, LIMIT_MAX);
        let (rows, vocab, hints) = {
            let conn = self.conn()?;
            let rows = search::search(conn, "", None, None, true, limit)?;
            let mut stmt = conn
                .prepare("SELECT name FROM subjects ORDER BY name")
                .map_err(|e| e.to_string())?;
            let names = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            drop(stmt);
            let vocab = suggest::active_subjects(&names);
            let hints =
                suggest::load_learned_hints(conn).map_err(|e| e.to_string())?;
            (rows, vocab, hints)
        };
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                let sug = suggest::suggest_from_filename(
                    suggest::stem_of(&r.name),
                    &vocab,
                    &hints,
                );
                json!({
                    "id": r.id,
                    "original_name": r.name,
                    "size_bytes": r.size,
                    "imported_at": r.imported_at,
                    "suggested_kind": sug.kind,
                    "suggested_chapter": sug.chapter,
                    "suggested_lesson": sug.lesson,
                    "suggested_subject": sug.subject,
                })
            })
            .collect();
        Ok(json!({"count": items.len(), "files": items}))
    }

    fn tool_search_files(&mut self, args: &Value) -> Result<Value, String> {
        let query = value_to_loose_string(args.get("query"));
        let limit = clamp_int(args.get("limit"), 20, LIMIT_MIN, LIMIT_MAX);

        let subject_id: Option<i64> = match args.get("subject") {
            None | Some(Value::Null) => None,
            Some(Value::String(subject_name)) => {
                let conn = self.conn()?;
                let found = conn
                    .query_row(
                        "SELECT id FROM subjects WHERE normalized = ?1",
                        params![match_key(subject_name)],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                match found {
                    Some(id) => Some(id),
                    None => {
                        return Ok(json!({"results": [], "note": "subject not found"}));
                    }
                }
            }
            Some(_) => return Ok(err_obj("subject must be a string")),
        };

        let kind: Option<String> = match args.get("kind") {
            None | Some(Value::Null) => None,
            Some(Value::String(k)) => Some(k.clone()),
            Some(_) => return Ok(json!({"results": []})),
        };

        let conn = self.conn()?;
        let rows = search::search(conn, &query, subject_id, kind.as_deref(), false, limit)?;
        let items: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "original_name": r.name,
                    "subject_name": r.subject,
                    "chapter": r.chapter,
                    "lesson": r.lesson,
                    "kind": r.kind,
                    "school_year": r.school_year,
                    "note": r.note,
                })
            })
            .collect();
        Ok(json!({ "results": items }))
    }

    fn tool_preview_file(&mut self, args: &Value) -> Result<Value, String> {
        let Some(fid) = parse_file_id(args.get("file_id")) else {
            return Ok(err_obj("file_id is required and must be an integer"));
        };
        if fid < 0 {
            return Ok(err_obj(&format!("File with id {fid} not found")));
        }
        let row: Option<(String, String, i64, String)> = {
            let conn = self.conn()?;
            conn.query_row(
                "SELECT original_name, stored_name, size_bytes, sha256 FROM files WHERE id = ?1",
                params![fid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
        };
        let Some((original_name, stored_name, size_bytes, sha256)) = row else {
            return Ok(err_obj(&format!("File with id {fid} not found")));
        };
        let max_chars = clamp_int(
            args.get("max_chars"),
            1500,
            MAX_CHARS_MIN,
            MAX_CHARS_MAX,
        ) as usize;
        let stored_path = self.files_dir().join(&stored_name);
        let preview = extract_preview(&stored_path, max_chars);
        Ok(json!({
            "id": fid,
            "original_name": original_name,
            "stored_name": stored_name,
            "size_bytes": size_bytes,
            "sha256": sha256,
            "preview": preview,
        }))
    }

    fn tool_classify_file(&mut self, args: &Value) -> Result<Value, String> {
        let Some(fid) = parse_file_id(args.get("file_id")) else {
            return Ok(err_obj("file_id is required and must be an integer"));
        };
        let subject = args
            .get("subject")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if subject.is_empty() {
            return Ok(err_obj("Subject name cannot be empty"));
        }
        let chapter_arg = args.get("chapter");
        if !is_valid_chapter_lesson(chapter_arg) {
            return Ok(err_obj("Chapter must be an integer between 1 and 40"));
        }
        let lesson_arg = args.get("lesson");
        if !is_valid_chapter_lesson(lesson_arg) {
            return Ok(err_obj("Lesson must be an integer between 1 and 40"));
        }
        let chapter = chapter_arg.and_then(|v| v.as_i64());
        let lesson = lesson_arg.and_then(|v| v.as_i64());

        let kind_arg = args.get("kind");
        let resolved_kind: Option<String> = match kind_arg {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) => match db::resolve_kind(s) {
                Some(r) => Some(r.to_string()),
                None => {
                    return Ok(err_obj(&format!(
                        "Invalid kind '{s}'; expected one of: {}",
                        db::ALLOWED_KINDS.join(", ")
                    )))
                }
            },
            Some(other) => {
                return Ok(err_obj(&format!(
                    "Invalid kind {}; expected one of: {}",
                    other,
                    db::ALLOWED_KINDS.join(", ")
                )))
            }
        };
        let school_year_arg = args.get("school_year");
        if let Some(v) = school_year_arg {
            if !v.is_null() && !v.is_string() {
                return Ok(err_obj("school_year must be a string"));
            }
        }
        let school_year: Option<String> = school_year_arg
            .filter(|v| !v.is_null())
            .map(|v| v.as_str().unwrap_or("").to_string());
        let tags_arg = args.get("tags");
        if let Some(v) = tags_arg {
            if !v.is_null() && !v.is_array() {
                return Ok(err_obj("tags must be a list of strings"));
            }
        }
        let tags: Vec<String> = tags_arg
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let note_arg = args.get("note");
        if let Some(v) = note_arg {
            if !v.is_null() && !v.is_string() {
                return Ok(err_obj("note must be a string"));
            }
        }
        let note: Option<String> = note_arg
            .filter(|v| !v.is_null())
            .map(|v| v.as_str().unwrap_or("").to_string());

        // Fetch first: never create the subject for a missing file.
        let conn = self.conn()?;
        let current = conn
            .query_row(
                "SELECT original_name, chapter, lesson, kind, school_year, note \
                 FROM files WHERE id = ?1",
                params![fid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((original_name, cur_chapter, cur_lesson, cur_kind, cur_year, cur_note)) = current
        else {
            return Ok(err_obj(&format!("File with id {fid} not found")));
        };

        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let subject_id = db::get_or_create(&tx, "subjects", &subject)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "could not create subject".to_string())?;
        let final_kind = resolved_kind.or(cur_kind);
        let final_year = school_year.or(cur_year);
        let final_note = note.or(cur_note);
        let final_chapter = chapter.or(cur_chapter);
        let final_lesson = lesson.or(cur_lesson);
        tx.execute(
            "UPDATE files SET subject_id = ?1, chapter = ?2, lesson = ?3, kind = ?4, \
             school_year = ?5, note = ?6 WHERE id = ?7",
            params![
                subject_id,
                final_chapter,
                final_lesson,
                final_kind,
                final_year,
                final_note,
                fid
            ],
        )
        .map_err(|e| e.to_string())?;

        if !tags.is_empty() {
            tx.execute("DELETE FROM file_tags WHERE file_id = ?1", params![fid])
                .map_err(|e| e.to_string())?;
            for tag in &tags {
                let t = tag.trim();
                if t.is_empty() {
                    continue;
                }
                if let Some(tag_id) = db::get_or_create(&tx, "tags", t).map_err(|e| e.to_string())? {
                    tx.execute(
                        "INSERT OR IGNORE INTO file_tags(file_id, tag_id) VALUES (?1, ?2)",
                        params![fid, tag_id],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
        }

        suggest::vote_tokens(&tx, &original_name, subject_id).map_err(|e| e.to_string())?;
        db::log(&tx, "mcp_classify", &format!("file {fid} → {subject}"))
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;

        Ok(json!({
            "status": "success",
            "file_id": fid,
            "subject": subject,
            "chapter": final_chapter,
            "lesson": final_lesson,
            "kind": final_kind,
        }))
    }

    fn tool_batch_classify(&mut self, args: &Value) -> Result<Value, String> {
        let items = match args.get("items") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => arr.clone(),
            Some(_) => return Ok(err_obj("items must be a list")),
        };
        let mut results: Vec<Value> = Vec::new();
        for item in &items {
            if !item.is_object() {
                results.push(json!({"file_id": null, "error": "Each batch item must be an object"}));
                continue;
            }
            match self.tool_classify_file(item) {
                Ok(v) => results.push(v),
                Err(e) => results.push(json!({
                    "file_id": item.get("file_id").cloned().unwrap_or(Value::Null),
                    "error": e,
                })),
            }
        }
        let processed = results.len();
        Ok(json!({"processed": processed, "results": results}))
    }

    fn tool_import_file(&mut self, args: &Value) -> Result<Value, String> {
        let path_str = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if path_str.trim().is_empty() {
            return Ok(json!({
                "status": "error",
                "message": "فایل پیدا نشد: —",
                "file_id": null,
                "existing_id": null,
            }));
        }
        let path = Path::new(path_str);
        if !path.is_file() {
            return Ok(json!({
                "status": "error",
                "message": format!("فایل پیدا نشد: {}", path.display()),
                "file_id": null,
                "existing_id": null,
            }));
        }
        let keep_duplicate = args
            .get("keep_duplicate")
            .map(|v| v == &Value::Bool(true))
            .unwrap_or(false);
        let display = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path_str.to_string());
        let lib = self.lib();
        let report = {
            let conn = self.conn()?;
            lib.import_paths(conn, &[path_str.to_string()], None, false, keep_duplicate)?
        };
        if let Some(imported) = report.imported.first() {
            return Ok(json!({
                "status": "imported",
                "message": format!("«{display}» افزوده شد"),
                "file_id": imported.file_id,
                "existing_id": null,
            }));
        }
        if let Some(skipped) = report.skipped.first() {
            let existing_id: Option<i64> = {
                let conn = self.conn()?;
                conn.query_row(
                    "SELECT id FROM files WHERE original_name = ?1 ORDER BY id LIMIT 1",
                    params![skipped.duplicate_of],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
            };
            return Ok(json!({
                "status": "duplicate",
                "message": format!("«{display}» تکرارِ «{}» است", skipped.duplicate_of),
                "file_id": null,
                "existing_id": existing_id,
            }));
        }
        Ok(json!({
            "status": "error",
            "message": format!("{display}: import failed"),
            "file_id": null,
            "existing_id": null,
        }))
    }

    fn tool_trash_file(&mut self, args: &Value) -> Result<Value, String> {
        let Some(fid) = parse_file_id(args.get("file_id")) else {
            return Ok(err_obj("file_id is required and must be an integer"));
        };
        let row: Option<(String, String)> = {
            let conn = self.conn()?;
            conn.query_row(
                "SELECT original_name, stored_name FROM files WHERE id = ?1",
                params![fid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
        };
        let Some((original_name, stored_name)) = row else {
            return Err(format!("File with id {fid} not found"));
        };
        let lib = self.lib();
        {
            let conn = self.conn()?;
            lib.delete_files(conn, &[fid])?;
        }
        let trash_name = lib
            .list_trash()
            .iter()
            .find(|e| e.original_name == original_name && e.stored_name == stored_name)
            .map(|e| e.trash_name.clone())
            .unwrap_or(stored_name);
        Ok(json!({
            "status": "success",
            "message": format!("File {original_name} moved to trash"),
            "trash_name": trash_name,
        }))
    }

    fn tool_list_trash(&mut self) -> Result<Value, String> {
        let lib = self.lib();
        let entries = lib.list_trash();
        let meta_dir = self.files_dir().join(".trash_meta");
        let trash_dir = self.files_dir().join(".trash");
        let mut items: Vec<Value> = Vec::new();
        for entry in &entries {
            let meta_path = meta_dir.join(format!("{}.json", entry.trash_name));
            let meta: Value = std::fs::read_to_string(&meta_path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| json!({}));
            let sha: Option<String> = hash_file(&trash_dir.join(&entry.trash_name))
                .ok()
                .or_else(|| meta.get("sha256").and_then(|s| s.as_str()).map(str::to_string));
            let deleted_at = match &entry.deleted_at {
                Some(d) if !d.is_empty() => d.clone(),
                _ => std::fs::metadata(trash_dir.join(&entry.trash_name))
                    .and_then(|m| m.modified())
                    .map(|t| {
                        chrono::DateTime::<chrono::Local>::from(t)
                            .format("%Y-%m-%dT%H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default(),
            };
            let get_meta = |key: &str| meta.get(key).cloned().unwrap_or(Value::Null);
            items.push(json!({
                "trash_name": entry.trash_name,
                "original_name": entry.original_name,
                "stored_name": entry.stored_name,
                "size": entry.size_bytes,
                "deleted_at": deleted_at,
                "subject_name": entry.subject_name.clone().unwrap_or_else(|| "?".to_string()),
                "kind": entry.kind.clone().unwrap_or_default(),
                "chapter": get_meta("chapter"),
                "lesson": get_meta("lesson"),
                "school_year": get_meta("school_year"),
                "sha256": sha,
                "note": meta.get("note").and_then(|n| n.as_str()).unwrap_or(""),
                "meta": meta,
            }));
        }
        Ok(json!({"count": items.len(), "items": items}))
    }

    fn tool_restore_trash_file(&mut self, args: &Value) -> Result<Value, String> {
        let raw_name = args.get("trash_name").and_then(|v| v.as_str()).unwrap_or("");
        if raw_name.trim().is_empty() {
            return Ok(err_obj("trash_name is required and must be a non-empty string"));
        }
        let trash_name = raw_name.trim().to_string();
        let lib = self.lib();
        let original_name = lib
            .list_trash()
            .iter()
            .find(|e| e.trash_name == trash_name)
            .map(|e| e.original_name.clone());
        let restored = {
            let conn = self.conn()?;
            lib.restore_trash(conn, &[trash_name.clone()])?
        };
        if restored == 0 {
            return Err(format!("Trash file not found: {trash_name}"));
        }
        let original_name = original_name.unwrap_or_else(|| trash_name.clone());
        let file_id: Option<i64> = {
            let conn = self.conn()?;
            conn.query_row(
                "SELECT id FROM files WHERE original_name = ?1 ORDER BY id DESC LIMIT 1",
                params![original_name],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
        };
        Ok(json!({
            "status": "success",
            "message": format!("File {original_name} restored to catalog"),
            "file_id": file_id,
        }))
    }

    fn tool_check_duplicates(&mut self) -> Result<Value, String> {
        let conn = self.conn()?;
        let serialize = |rows: &[(i64, String, i64, String, String)]| -> Vec<Value> {
            rows.iter()
                .map(|(id, name, size, sha, imported)| {
                    json!({
                        "id": id,
                        "original_name": name,
                        "size_bytes": size,
                        "sha256": sha,
                        "imported_at": imported,
                    })
                })
                .collect()
        };
        let fetch = |conn: &Connection, where_clause: &str, key: &str| -> Result<Vec<(i64, String, i64, String, String)>, String> {
            let sql = format!(
                "SELECT id, original_name, size_bytes, sha256, imported_at FROM files \
                 WHERE {where_clause} ORDER BY imported_at"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![key], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            Ok(rows)
        };

        let dup_shas: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT sha256 FROM files GROUP BY sha256 HAVING COUNT(*) > 1")
                .map_err(|e| e.to_string())?;
            let collected = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            collected
        };
        let mut exact = Vec::new();
        for sha in &dup_shas {
            let rows = fetch(conn, "sha256 = ?1", sha)?;
            if rows.is_empty() {
                continue;
            }
            let wasted = ((rows.len() - 1) as i64) * rows[0].2;
            exact.push(json!({
                "label": "تکراری کامل",
                "detail": format!("{} نسخه‌ی یکسان — فضای اشغال‌شده‌ی تکراری: {} بایت", rows.len(), wasted),
                "files": serialize(&rows),
            }));
        }

        let conflict_names: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name_norm FROM files GROUP BY name_norm \
                     HAVING COUNT(DISTINCT sha256) > 1",
                )
                .map_err(|e| e.to_string())?;
            let collected = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            collected
        };
        let mut conflicts = Vec::new();
        for name in &conflict_names {
            let rows = fetch(conn, "name_norm = ?1", name)?;
            conflicts.push(json!({
                "label": "نسخه‌های متفاوت با نام یکسان",
                "detail": "احتمالاً نسخه‌های مختلف یک فایل‌اند — قبل از استفاده مقایسه کن",
                "files": serialize(&rows),
            }));
        }

        Ok(json!({
            "exact_duplicates": exact,
            "version_conflicts": conflicts,
        }))
    }

    fn tool_export_package(&mut self, args: &Value) -> Result<Value, String> {
        let Some(raw_ids) = args.get("file_ids").and_then(|v| v.as_array()) else {
            return Ok(err_obj("file_ids must be a list of integers"));
        };
        let mut file_ids: Vec<i64> = Vec::new();
        for fid in raw_ids {
            let parsed = match fid {
                Value::Number(num) => num
                    .as_i64()
                    .or_else(|| num.as_f64().map(|f| f as i64)),
                Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            match parsed {
                Some(n) => file_ids.push(n),
                None => return Ok(err_obj("file_ids must contain integers")),
            }
        }
        let output_path = args
            .get("output_path")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if output_path.trim().is_empty() {
            return Ok(err_obj("output_path is required"));
        }
        if file_ids.is_empty() {
            return Ok(err_obj("file_ids cannot be empty"));
        }
        let out_path = PathBuf::from(output_path);
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let files_dir = self.files_dir();
        let conn = self.conn()?;
        let info = package::export_package(
            conn,
            &files_dir,
            &file_ids,
            &out_path,
            false,
            false,
        )?;
        let out_name = out_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let _ = db::log(
            conn,
            "mcp_export",
            &format!("{} files -> {out_name}", info.count),
        );
        Ok(json!({
            "status": "success",
            "path": info.path,
            "count": info.count,
            "manifest_sha256": info.manifest_sha256,
        }))
    }

    fn tool_verify_package(&mut self, args: &Value) -> Result<Value, String> {
        let raw = args.get("package_path").and_then(|v| v.as_str()).unwrap_or("");
        if raw.trim().is_empty() {
            return Ok(err_obj("package_path is required"));
        }
        let path = Path::new(raw);
        if !path.is_file() {
            return Ok(err_obj(&format!("Package file not found: {}", path.display())));
        }
        let report = package::verify_package(path);
        Ok(json!({"ok": report.ok, "problems": report.problems}))
    }

    fn tool_backup_library(&mut self, args: &Value) -> Result<Value, String> {
        let out_dir = args
            .get("output_dir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                darspack_lib::core::library::default_library_path()
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("."))
            });
        std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let out_file = backup_filename(&out_dir);
        let lib = self.lib();
        let info = package::backup_library(&lib, &out_file)?;
        {
            let conn = self.conn()?;
            let _ = db::log(
                conn,
                "mcp_backup",
                &format!(
                    "snapshot saved to {}",
                    out_file.file_name().unwrap_or_default().to_string_lossy()
                ),
            );
        }
        Ok(json!({
            "status": "success",
            "path": out_file.to_string_lossy(),
            "file_count": info.count,
            "missing_count": info.missing_count,
            "missing": info.missing,
        }))
    }

    fn tool_get_stats(&mut self) -> Result<Value, String> {
        let conn = self.conn()?;
        let per_subject: Vec<Value> = {
            let mut stmt = conn
                .prepare(
                    "SELECT s.name, COUNT(*) FROM files f JOIN subjects s ON s.id = f.subject_id \
                     GROUP BY s.name ORDER BY COUNT(*) DESC",
                )
                .map_err(|e| e.to_string())?;
            let collected = stmt
                .query_map([], |r| {
                    Ok(json!({"subject": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?}))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            collected
        };
        let per_kind: Vec<Value> = {
            let mut stmt = conn
                .prepare(
                    "SELECT kind, COUNT(*) FROM files WHERE kind IS NOT NULL \
                     GROUP BY kind ORDER BY COUNT(*) DESC",
                )
                .map_err(|e| e.to_string())?;
            let collected = stmt
                .query_map([], |r| {
                    Ok(json!({"kind": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?}))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            collected
        };
        let (file_count, total_bytes): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM files",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let dedup_bytes: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(size_bytes), 0) FROM import_skips",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let unclassified: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE subject_id IS NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "file_count": file_count,
            "total_bytes": total_bytes,
            "dedup_bytes_saved": dedup_bytes,
            "unclassified_count": unclassified,
            "per_subject": per_subject,
            "per_kind": per_kind,
        }))
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "darspack_list_subjects" => self.tool_list_subjects(),
            "darspack_add_subject" => self.tool_add_subject(args),
            "darspack_get_unclassified_files" => self.tool_get_unclassified_files(args),
            "darspack_search_files" => self.tool_search_files(args),
            "darspack_preview_file" => self.tool_preview_file(args),
            "darspack_classify_file" => self.tool_classify_file(args),
            "darspack_batch_classify" => self.tool_batch_classify(args),
            "darspack_import_file" => self.tool_import_file(args),
            "darspack_trash_file" => self.tool_trash_file(args),
            "darspack_list_trash" => self.tool_list_trash(),
            "darspack_restore_trash_file" => self.tool_restore_trash_file(args),
            "darspack_check_duplicates" => self.tool_check_duplicates(),
            "darspack_export_package" => self.tool_export_package(args),
            "darspack_verify_package" => self.tool_verify_package(args),
            "darspack_backup_library" => self.tool_backup_library(args),
            "darspack_get_stats" => self.tool_get_stats(),
            _ => Err(format!("Unknown tool: {name}")),
        }
    }

    fn error_reply(id: Value, code: i64, message: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
    }

    fn result_reply(id: Value, result: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    }

    fn handle_single(&mut self, req: &Value) -> Option<Value> {
        let Some(obj) = req.as_object() else {
            return Some(Self::error_reply(Value::Null, -32600, "Invalid Request"));
        };
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        let is_notification = obj.get("id").map_or(true, |v| v.is_null());

        let mut params_owned: Value = json!({});
        let params: &Value = match obj.get("params") {
            None | Some(Value::Null) => {
                params_owned = json!({});
                &params_owned
            }
            Some(v @ Value::Object(_)) => v,
            Some(_) => {
                if is_notification {
                    return None;
                }
                return Some(Self::error_reply(id, -32602, "Invalid params"));
            }
        };

        if is_notification {
            return None;
        }

        let method_value = obj.get("method");
        let method = method_value.and_then(|m| m.as_str()).unwrap_or("");
        match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(|v| v.as_str());
                let version = match requested {
                    Some(r) if SUPPORTED_PROTOCOL_VERSIONS.contains(&r) => r.to_string(),
                    _ => PROTOCOL_VERSION.to_string(),
                };
                Some(Self::result_reply(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {"listChanged": false}},
                        "serverInfo": {
                            "name": "darspack-mcp",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "instructions": INSTRUCTIONS,
                    }),
                ))
            }
            "tools/list" => {
                let tools: Vec<Value> = tools_schema()
                    .into_iter()
                    .map(|mut entry| {
                        let name = entry.get("name").and_then(|n| n.as_str()).unwrap_or("");
                        if READ_ONLY_TOOLS.contains(&name) {
                            if let Some(obj_mut) = entry.as_object_mut() {
                                obj_mut.insert(
                                    "annotations".to_string(),
                                    json!({"readOnlyHint": true}),
                                );
                            }
                        }
                        entry
                    })
                    .collect();
                Some(Self::result_reply(id, json!({ "tools": tools })))
            }
            "tools/call" => {
                let empty_args = json!({});
                let arguments: &Value = match params.get("arguments") {
                    None | Some(Value::Null) => &empty_args,
                    Some(v @ Value::Object(_)) => v,
                    Some(_) => {
                        return Some(Self::error_reply(id, -32602, "Invalid params"));
                    }
                };
                let name_value = params.get("name");
                let Some(tool_name) = name_value.and_then(|v| v.as_str()) else {
                    let shown = match name_value {
                        Some(v) => v.to_string(),
                        None => "None".to_string(),
                    };
                    return Some(Self::error_reply(
                        id,
                        -32601,
                        &format!("Unknown tool: {shown}"),
                    ));
                };
                if !tools_schema()
                    .iter()
                    .any(|t| t.get("name").and_then(|n| n.as_str()) == Some(tool_name))
                {
                    return Some(Self::error_reply(
                        id,
                        -32601,
                        &format!("Unknown tool: {tool_name}"),
                    ));
                }
                match self.call_tool(tool_name, arguments) {
                    Ok(data) => {
                        let text = serde_json::to_string_pretty(&data).unwrap_or_default();
                        Some(Self::result_reply(
                            id,
                            json!({
                                "content": [{"type": "text", "text": text}],
                            }),
                        ))
                    }
                    Err(e) => {
                        let text = serde_json::to_string(&json!({"error": e}))
                            .unwrap_or_default();
                        Some(Self::result_reply(
                            id,
                            json!({
                                "content": [{"type": "text", "text": text}],
                                "isError": true,
                            }),
                        ))
                    }
                }
            }
            "resources/list" => Some(Self::result_reply(id, json!({"resources": []}))),
            "resources/templates/list" => {
                Some(Self::result_reply(id, json!({"resourceTemplates": []})))
            }
            "prompts/list" => Some(Self::result_reply(id, json!({"prompts": []}))),
            "logging/setLevel" | "ping" => Some(Self::result_reply(id, json!({}))),
            _ => {
                let shown = match method_value {
                    None | Some(Value::Null) => "None".to_string(),
                    Some(v) => v
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string()),
                };
                Some(Self::error_reply(
                    id,
                    -32601,
                    &format!("Method not found: {shown}"),
                ))
            }
        }
    }

    pub fn handle_message(&mut self, req: &Value) -> Option<Value> {
        if let Some(arr) = req.as_array() {
            let replies: Vec<Value> = arr
                .iter()
                .filter_map(|item| self.handle_message(item))
                .collect();
            if replies.is_empty() {
                None
            } else {
                Some(Value::Array(replies))
            }
        } else {
            self.handle_single(req)
        }
    }
}

/// Jalali-dated backup filename with a counter suffix when taken,
/// mirror of the Python app's `backup_filename`.
fn backup_filename(dir: &Path) -> PathBuf {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    let (jy, jm, jd) = jalali_from_gregorian(today.year(), today.month(), today.day());
    let base = format!("darspack-backup-{jy}-{jm:02}-{jd:02}");
    let mut candidate = dir.join(format!("{base}.zip"));
    let mut n = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{base}-{n}.zip"));
        n += 1;
    }
    candidate
}

// --- library resolution -----------------------------------------------------------

fn resolve_library(arg: Option<String>) -> PathBuf {
    if let Some(a) = arg.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(a);
    }
    if let Ok(env_path) = std::env::var("DARSPACK_LIBRARY") {
        if !env_path.trim().is_empty() {
            return PathBuf::from(env_path);
        }
    }
    let settings = AppSettings::load(&platform_config_dir());
    if let Some(p) = settings.library_path.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(p);
    }
    // Python-app compat: a settings.json inside the default library
    // folder may point at a custom "library" folder.
    let default_lib = darspack_lib::core::library::default_library_path();
    let py_settings = default_lib.join("settings.json");
    if let Ok(text) = std::fs::read_to_string(&py_settings) {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if let Some(lib) = value.get("library").and_then(|v| v.as_str()) {
                if !lib.trim().is_empty() {
                    return PathBuf::from(lib);
                }
            }
        }
    }
    default_lib
}

/// Launch triple for this running binary: the `--print-*` and
/// `--selftest` reports must describe the server exactly as a client
/// would start it, resolved through the same library lookup the
/// server itself uses.
fn self_launch(library: &Path) -> McpLaunch {
    let exe = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("darspack-mcp"));
    McpLaunch::from_command(exe, library)
}

fn build_selftest_report(library_arg: Option<String>) -> (Value, i32) {
    let library = resolve_library(library_arg);
    let launch = self_launch(&library);
    let mut server = McpServer::new(library.clone());

    let listed = server.handle_message(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}
    }));
    let tool_names: Vec<String> = listed
        .as_ref()
        .and_then(|r| r.get("result"))
        .and_then(|r| r.get("tools"))
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|tool| tool.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let pinged = server.handle_message(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "ping"
    }));
    let ping_ok = pinged
        .as_ref()
        .and_then(|r| r.get("result"))
        .map(|r| r == &json!({}))
        .unwrap_or(false);
    let tools_ok = !tool_names.is_empty();
    let library_exists = library.is_dir();
    let command_line = launch.command_line();
    let ok = ping_ok && tools_ok;
    let report = json!({
        "ok": ok,
        "server": "darspack-mcp",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol_versions": SUPPORTED_PROTOCOL_VERSIONS,
        "launch_mode": "binary",
        "command": command_line,
        "library": library.to_string_lossy(),
        "library_exists": library_exists,
        "tool_count": tool_names.len(),
        "tools": tool_names,
        "checks": [
            {"check": "json_rpc", "ok": ping_ok},
            {"check": "tools_registered", "ok": tools_ok},
            {"check": "launch_mode", "ok": true, "mode": "binary"},
            {
                "check": "library_present",
                "ok": library_exists,
                "path": library.to_string_lossy(),
                "note": "not required for connecting; the app creates it on first run",
            },
        ],
        "note": "",
    });
    (report, if ok { 0 } else { 1 })
}

fn print_config(library_arg: Option<String>, opencode: bool) -> Value {
    let library = resolve_library(library_arg);
    let launch = self_launch(&library);
    if opencode {
        build_opencode_config(&launch)
    } else {
        build_mcp_config(&launch)
    }
}

fn run_stdio_server(root: PathBuf) -> i32 {
    let mut server = McpServer::new(root);
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line
            .strip_prefix('\u{feff}')
            .unwrap_or(&line)
            .trim()
            .to_string();
        if trimmed.is_empty() {
            continue;
        }
        let response: Value = match serde_json::from_str(&trimmed) {
            Ok(req) => match server.handle_message(&req) {
                Some(resp) => resp,
                None => continue,
            },
            Err(_) => json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32700, "message": "Parse error"},
            }),
        };
        let data = match serde_json::to_string(&response) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if writeln!(out, "{data}").is_err() || out.flush().is_err() {
            break;
        }
    }
    0
}

fn usage() -> &'static str {
    "usage: darspack-mcp [library] [--library PATH] [--selftest] [--print-config [--format mcp|opencode]] [--print-agent-prompt] [--version]"
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut library_arg: Option<String> = None;
    let mut selftest = false;
    let mut print_cfg = false;
    let mut print_prompt = false;
    let mut opencode_format = false;

    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].clone();
        if arg == "--selftest" {
            selftest = true;
        } else if arg == "--print-config" {
            print_cfg = true;
        } else if arg == "--print-agent-prompt" {
            print_prompt = true;
        } else if arg == "--version" || arg == "-V" {
            println!("darspack-mcp {}", env!("CARGO_PKG_VERSION"));
            return;
        } else if arg == "--library" {
            i += 1;
            match argv.get(i) {
                Some(v) => library_arg = Some(v.clone()),
                None => {
                    eprintln!("--library requires a path\n{}", usage());
                    std::process::exit(2);
                }
            }
        } else if let Some(v) = arg.strip_prefix("--library=") {
            library_arg = Some(v.to_string());
        } else if arg == "--format" {
            i += 1;
            match argv.get(i).map(|s| s.as_str()) {
                Some("opencode") => opencode_format = true,
                Some("mcp") => opencode_format = false,
                _ => {
                    eprintln!("--format expects mcp or opencode\n{}", usage());
                    std::process::exit(2);
                }
            }
        } else if let Some(v) = arg.strip_prefix("--format=") {
            match v {
                "opencode" => opencode_format = true,
                "mcp" => opencode_format = false,
                _ => {
                    eprintln!("--format expects mcp or opencode\n{}", usage());
                    std::process::exit(2);
                }
            }
        } else if arg.starts_with('-') {
            eprintln!("unknown argument: {arg}\n{}", usage());
            std::process::exit(2);
        } else if library_arg.is_some() {
            eprintln!("unexpected extra argument: {arg}\n{}", usage());
            std::process::exit(2);
        } else {
            library_arg = Some(arg);
        }
        i += 1;
    }

    if print_cfg {
        let config = print_config(library_arg, opencode_format);
        println!(
            "{}",
            serde_json::to_string_pretty(&config).unwrap_or_default()
        );
        return;
    }
    if selftest {
        let (report, code) = build_selftest_report(library_arg);
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
        std::process::exit(code);
    }
    if print_prompt {
        let library = resolve_library(library_arg);
        println!("{}", build_agent_prompt(&self_launch(&library)));
        return;
    }

    let root = resolve_library(library_arg);
    std::process::exit(run_stdio_server(root));
}

#[cfg(test)]
mod tests {
    use super::*;
    use darspack_lib::core::library::Library;

    fn test_server(label: &str) -> (McpServer, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "darspack-mcptest-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("library");
        let lib = Library::new(root.clone());
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        drop(conn);
        (McpServer::new(root), base)
    }

    fn call_tool(server: &mut McpServer, name: &str, args: Value) -> Value {
        let req = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args},
        });
        let resp = server.handle_message(&req).expect("reply expected");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn initialize_and_tools_list() {
        let (mut server, base) = test_server("init");
        let resp = server.handle_message(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26"},
        })).unwrap();
        assert_eq!(resp["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(resp["result"]["serverInfo"]["name"], "darspack-mcp");

        let resp = server.handle_message(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "initialize",
            "params": {"protocolVersion": "2099-01-01"},
        })).unwrap();
        assert_eq!(resp["result"]["protocolVersion"], PROTOCOL_VERSION);

        let resp = server.handle_message(&json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}
        })).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 16);
        let search_tool = tools.iter().find(|t| t["name"] == "darspack_search_files").unwrap();
        assert_eq!(search_tool["annotations"]["readOnlyHint"], true);
        let classify_tool = tools.iter().find(|t| t["name"] == "darspack_classify_file").unwrap();
        assert!(classify_tool.get("annotations").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn search_and_classify_partial_merge() {
        let (mut server, base) = test_server("classify");
        let found = call_tool(
            &mut server,
            "darspack_search_files",
            json!({"query": "ریاضی"}),
        );
        assert_eq!(found["results"].as_array().unwrap().len(), 3);

        let unclassified = call_tool(
            &mut server,
            "darspack_get_unclassified_files",
            json!({}),
        );
        let target = unclassified["files"][0]["id"].as_i64().unwrap();

        let classified = call_tool(
            &mut server,
            "darspack_classify_file",
            json!({"file_id": target, "subject": "مطالعات اجتماعی", "chapter": 2}),
        );
        assert_eq!(classified["status"], "success");
        assert_eq!(classified["chapter"], 2);
        assert_eq!(classified["subject"], "مطالعات اجتماعی");

        // Subject-only classify keeps the stored chapter.
        let again = call_tool(
            &mut server,
            "darspack_classify_file",
            json!({"file_id": target, "subject": "هنر"}),
        );
        assert_eq!(again["chapter"], 2);
        assert_eq!(again["subject"], "هنر");

        // Invalid chapter is a validation error dict, not an exception.
        let bad = call_tool(
            &mut server,
            "darspack_classify_file",
            json!({"file_id": target, "subject": "هنر", "chapter": 99}),
        );
        assert!(bad["error"].as_str().unwrap().contains("Chapter"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_library_honours_env_var_without_an_argument() {
        let expected = std::env::temp_dir().join("darspack-mcp-env-library");
        std::env::set_var("DARSPACK_LIBRARY", &expected);
        let resolved = resolve_library(None);
        std::env::remove_var("DARSPACK_LIBRARY");
        assert_eq!(resolved, expected);
    }

    #[test]
    fn prompt_tool_summary_matches_registered_tools() {
        use std::collections::HashSet;
        let registered: HashSet<String> = tools_schema()
            .iter()
            .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(str::to_string))
            .collect();
        let summarized: HashSet<&str> =
            darspack_lib::core::mcp_launch::TOOL_SUMMARY.iter().map(|(name, _)| *name).collect();
        assert_eq!(registered.len(), summarized.len());
        assert!(summarized.iter().all(|name| registered.contains(*name)));
    }

    #[test]
    fn unknown_tool_method_and_notification() {
        let (mut server, base) = test_server("errors");
        let resp = server.handle_message(&json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": {"name": "nope_tool", "arguments": {}},
        })).unwrap();
        assert_eq!(resp["error"]["code"], -32601);

        let resp = server.handle_message(&json!({
            "jsonrpc": "2.0", "id": 10, "method": "bogus/method", "params": {}
        })).unwrap();
        assert_eq!(resp["error"]["code"], -32601);

        // Notifications (no id) never get a reply.
        let resp = server.handle_message(&json!({
            "jsonrpc": "2.0", "method": "initialize", "params": {}
        }));
        assert!(resp.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
