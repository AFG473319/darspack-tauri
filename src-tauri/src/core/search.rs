//! Search over the catalog (جست‌وجو).
//!
//! Port of the Python app's `core/search.py`: query and stored names go
//! through `match_key()`, multi-token queries are AND-ed, «فصل N»/«درس N»
//! phrases stay atomic and also match the structured chapter/lesson
//! columns, a prefix match on the first token ranks first, ties break
//! by recency. Powers the LAN phone search endpoint (and reusable by
//! the desktop later). Search covers names and metadata only — not the
//! text inside PDFs.

use rusqlite::{params_from_iter, types::Value, Connection};

use super::normalize::match_key;

const MAX_TOKENS: usize = 8;
const MAX_TOKEN_LEN: usize = 64;

/// Word numbers in the Python phrase regex's alternation order
/// (longest first, so «دوازده» is never read as «دو»).
const PHRASE_WORDS: [(&str, i64); 12] = [
    ("دوازده", 12),
    ("یازده", 11),
    ("ده", 10),
    ("نه", 9),
    ("هشت", 8),
    ("هفت", 7),
    ("شش", 6),
    ("پنج", 5),
    ("چهار", 4),
    ("سه", 3),
    ("دو", 2),
    ("یک", 1),
];

#[derive(Debug, Clone)]
struct Token {
    text: String,
    num: Option<i64>,
    field: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct SearchRow {
    pub id: i64,
    pub name: String,
    pub subject: Option<String>,
    pub chapter: Option<i64>,
    pub lesson: Option<i64>,
    pub kind: Option<String>,
    pub size: i64,
    pub available: bool,
    pub school_year: Option<String>,
    pub note: String,
    pub imported_at: String,
}

fn is_arabic_script(ch: char) -> bool {
    (0x0600..=0x06FF).contains(&(ch as u32))
}

/// Try to read a «فصل/درس N» number right after `label` at byte `idx`
/// in the match-keyed text. Returns (num, byte length of the number
/// part incl. leading spaces). Mirrors the Python phrase regex:
/// 1–2 digits or a word number, not followed by an Arabic-script letter.
fn parse_phrase_number(key: &str, idx: usize, label: &str) -> Option<(i64, usize)> {
    let rest = &key[idx + label.len()..];
    let trimmed = rest.trim_start_matches(' ');
    let skipped = rest.len() - trimmed.len();

    let digit_len = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=2).contains(&digit_len) {
        let after = trimmed[digit_len..].chars().next();
        if after.map_or(true, |c| !is_arabic_script(c)) {
            if let Ok(n) = trimmed[..digit_len].parse::<i64>() {
                return Some((n, skipped + digit_len));
            }
        }
    }
    for (word, num) in PHRASE_WORDS {
        if let Some(after_word) = trimmed.strip_prefix(word) {
            let blocked = after_word.chars().next().map_or(false, is_arabic_script);
            if !blocked {
                return Some((num, skipped + word.len()));
            }
        }
    }
    None
}

fn tokenize(key: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut seg_start = 0usize;
    let mut scan = 0usize;

    let mut add_plain = |out: &mut Vec<Token>, text: &str| {
        for word in text.split_whitespace() {
            out.push(Token {
                text: word.chars().take(MAX_TOKEN_LEN).collect(),
                num: None,
                field: None,
            });
        }
    };

    while scan < key.len() {
        let next_fasl = key[scan..].find("فصل").map(|i| scan + i);
        let next_dars = key[scan..].find("درس").map(|i| scan + i);
        let (idx, label, field) = match (next_fasl, next_dars) {
            (Some(a), Some(b)) => {
                if a <= b {
                    (a, "فصل", "chapter")
                } else {
                    (b, "درس", "lesson")
                }
            }
            (Some(a), None) => (a, "فصل", "chapter"),
            (None, Some(b)) => (b, "درس", "lesson"),
            (None, None) => break,
        };
        match parse_phrase_number(key, idx, label) {
            Some((num, consumed)) => {
                add_plain(&mut out, &key[seg_start..idx]);
                let end = idx + label.len() + consumed;
                out.push(Token {
                    text: key[idx..end].trim().chars().take(MAX_TOKEN_LEN).collect(),
                    num: Some(num),
                    field: Some(field),
                });
                seg_start = end;
                scan = end;
            }
            None => {
                scan = idx + label.len();
            }
        }
    }
    add_plain(&mut out, &key[seg_start..]);
    out.truncate(MAX_TOKENS);
    out
}

fn escape_like(text: &str) -> String {
    text.replace('/', "//")
        .replace('%', "/%")
        .replace('_', "/_")
}

/// Shared WHERE builder for `search()` and `search_total()`, mirroring
/// the Python app's clause construction exactly.
fn build_where(
    query: &str,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
) -> (String, Vec<Value>, Vec<Token>) {
    let tokens = tokenize(&match_key(query));
    let mut params: Vec<Value> = Vec::new();
    let mut parts: Vec<String> = Vec::new();

    for tok in &tokens {
        let like = format!("%{}%", escape_like(&tok.text));
        let mut clause = String::from(
            "(f.name_norm LIKE ? ESCAPE '/' OR s.normalized LIKE ? ESCAPE '/' \
             OR f.note LIKE ? ESCAPE '/' OR f.kind LIKE ? ESCAPE '/' \
             OR EXISTS (SELECT 1 FROM file_tags ftg JOIN tags tgt ON tgt.id = ftg.tag_id \
             WHERE ftg.file_id = f.id AND tgt.normalized LIKE ? ESCAPE '/')",
        );
        for _ in 0..5 {
            params.push(Value::Text(like.clone()));
        }
        if let (Some(num), Some(field)) = (tok.num, tok.field) {
            clause.push_str(&format!(" OR f.{field} = ?"));
            params.push(Value::Integer(num));
        }
        clause.push(')');
        parts.push(clause);
    }
    if let Some(sid) = subject_id {
        parts.push("f.subject_id = ?".to_string());
        params.push(Value::Integer(sid));
    }
    if unclassified_only {
        parts.push("f.subject_id IS NULL".to_string());
    }
    if let Some(k) = kind {
        parts.push("f.kind = ?".to_string());
        params.push(Value::Text(k.to_string()));
    }
    let where_sql = if parts.is_empty() {
        "1".to_string()
    } else {
        parts.join("\n  AND ")
    };
    (where_sql, params, tokens)
}

pub fn search(
    conn: &Connection,
    query: &str,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
    limit: i64,
) -> Result<Vec<SearchRow>, String> {
    let (where_sql, where_params, tokens) =
        build_where(query, subject_id, kind, unclassified_only);

    // The rank placeholder precedes the WHERE placeholders in the SQL
    // text, so positional params must be ordered accordingly.
    let mut params: Vec<Value> = Vec::new();
    let rank = if let Some(first) = tokens.first() {
        params.push(Value::Text(format!(
            "{}%",
            escape_like(&first.text)
        )));
        "CASE WHEN f.name_norm LIKE ? ESCAPE '/' THEN 0 ELSE 1 END".to_string()
    } else {
        "0".to_string()
    };
    params.extend(where_params);
    params.push(Value::Integer(limit));

    let sql = format!(
        "SELECT f.id, f.original_name, s.name, f.chapter, f.lesson, f.kind, \
         f.size_bytes, f.available, f.school_year, f.note, f.imported_at, {rank} AS rank \
         FROM files f LEFT JOIN subjects s ON s.id = f.subject_id \
         WHERE {where_sql} \
         ORDER BY rank, f.imported_at DESC \
         LIMIT ?"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_from_iter(params.iter()), |r| {
            Ok(SearchRow {
                id: r.get(0)?,
                name: r.get(1)?,
                subject: r.get(2)?,
                chapter: r.get(3)?,
                lesson: r.get(4)?,
                kind: r.get(5)?,
                size: r.get(6)?,
                available: r.get::<_, i64>(7)? != 0,
                school_year: r.get(8)?,
                note: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                imported_at: r.get(10)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn search_total(
    conn: &Connection,
    query: &str,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
) -> Result<i64, String> {
    let (where_sql, params, _) = build_where(query, subject_id, kind, unclassified_only);
    let sql = format!(
        "SELECT COUNT(*) FROM files f \
         LEFT JOIN subjects s ON s.id = f.subject_id WHERE {where_sql}"
    );
    conn.query_row(&sql, params_from_iter(params.iter()), |r| r.get(0))
        .map_err(|e| e.to_string())
}

pub fn unclassified_count(conn: &Connection) -> Result<i64, String> {
    conn.query_row("SELECT COUNT(*) FROM files WHERE subject_id IS NULL", [], |r| {
        r.get(0)
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Library;
    use std::path::PathBuf;

    fn setup(label: &str) -> (PathBuf, rusqlite::Connection) {
        let base = std::env::temp_dir().join(format!(
            "darspack-searchtest-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let lib = Library::new(base.join("library"));
        let mut conn = lib.connect().unwrap();
        lib.seed_sample(&mut conn).unwrap();
        (base, conn)
    }

    #[test]
    fn tokenize_keeps_phrases_atomic() {
        let toks = tokenize(&match_key("ریاضی نمونه سوال فصل ۵"));
        assert_eq!(toks.len(), 4);
        assert_eq!(toks[3].num, Some(5));
        assert_eq!(toks[3].field, Some("chapter"));
        let toks2 = tokenize(&match_key("درس سه"));
        assert_eq!(toks2.len(), 1);
        assert_eq!(toks2[0].num, Some(3));
        assert_eq!(toks2[0].field, Some("lesson"));
    }

    #[test]
    fn search_matches_text_and_structured_columns() {
        let (base, conn) = setup("structured");
        // Rename one file so its name no longer mentions فصل ۵; the
        // structured chapter column must still find it.
        conn.execute(
            "UPDATE files SET original_name = 'خلاصه.txt', name_norm = 'خلاصه.txt' \
             WHERE chapter = 5",
            [],
        )
        .unwrap();
        debug_assert!(conn
            .query_row("SELECT COUNT(*) FROM files WHERE chapter = 5", [], |r| r.get::<_, i64>(0))
            .unwrap()
            >= 1);
        let rows = search(&conn, "فصل ۵", None, None, false, 300).unwrap();
        assert!(rows.iter().any(|r| r.chapter == Some(5)));
        let total = search_total(&conn, "فصل ۵", None, None, false).unwrap();
        assert_eq!(total as usize, rows.len());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn search_filters_and_unclassified() {
        let (base, conn) = setup("filters");
        let all = search(&conn, "", None, None, false, 300).unwrap();
        assert_eq!(all.len(), 9);
        let unclassified = search(&conn, "", None, None, true, 300).unwrap();
        assert_eq!(unclassified.len(), 1);
        assert_eq!(unclassified_count(&conn).unwrap(), 1);
        let math_subject = conn
            .query_row("SELECT id FROM subjects WHERE name = 'ریاضی'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let math = search(&conn, "", Some(math_subject), None, false, 300).unwrap();
        assert_eq!(math.len(), 3);
        let arabic = search(&conn, "رياضي", None, None, false, 300).unwrap();
        assert_eq!(arabic.len(), 3);
        let _ = std::fs::remove_dir_all(&base);
    }
}
