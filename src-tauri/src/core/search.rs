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
/// Total query length bound, in chars, applied before tokenizing:
/// the token work and the folded remainder stay proportional to
/// this, never to an unbounded input.
const MAX_QUERY_CHARS: usize = 1024;
const MAX_FOLDED_TOKEN_CHARS: usize = 512;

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
    let bounded: String = key.chars().take(MAX_QUERY_CHARS).collect();
    let key: &str = &bounded;
    let mut out: Vec<Token> = Vec::new();
    let mut seg_start = 0usize;
    let mut scan = 0usize;

    let add_plain = |out: &mut Vec<Token>, text: &str| {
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
    if out.len() > MAX_TOKENS {
        // Tokens past the eighth are not dropped: they fold, in
        // order, into the eighth token as one phrase (bounded by
        // the query-length cap above and the folded cap here).
        // The eighth token keeps any structured فصل/درس number it
        // carried; the folded remainder matches as phrase text.
        let mut tail: Vec<Token> = out.drain(MAX_TOKENS - 1..).collect();
        let folded: String = tail
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_FOLDED_TOKEN_CHARS)
            .collect();
        tail[0].text = folded;
        out.push(tail.remove(0));
    }
    out
}

/// One candidate row with its match-keyed fields, ready for the
/// in-Rust token filter. `note` and `kind` are display text, so
/// their keys are computed here with the same `match_key` the
/// query goes through; the name, subject, and tag keys come from
/// the stored normalized columns.
struct CandidateRow {
    row: SearchRow,
    name_key: String,
    subject_key: String,
    note_key: String,
    kind_key: String,
    tag_keys: Vec<String>,
}

fn token_matches(cand: &CandidateRow, tok: &Token) -> bool {
    if let (Some(num), Some(field)) = (tok.num, tok.field) {
        let value = match field {
            "chapter" => cand.row.chapter,
            "lesson" => cand.row.lesson,
            _ => None,
        };
        if value == Some(num) {
            return true;
        }
    }
    cand.name_key.contains(&tok.text)
        || cand.subject_key.contains(&tok.text)
        || cand.note_key.contains(&tok.text)
        || cand.kind_key.contains(&tok.text)
        || cand.tag_keys.iter().any(|t| t.contains(&tok.text))
}

fn query_tokens(query: &str) -> Vec<Token> {
    let bounded: String = query.chars().take(MAX_QUERY_CHARS).collect();
    tokenize(&match_key(&bounded))
}

/// Rows passing the structured filters (subject, kind,
/// unclassified), newest first, with normalized tag keys attached.
fn fetch_candidates(
    conn: &Connection,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
) -> Result<Vec<CandidateRow>, String> {
    let mut sql = String::from(
        "SELECT f.id, f.original_name, s.name, f.chapter, f.lesson, f.kind, \
         f.size_bytes, f.available, f.school_year, f.note, f.imported_at, \
         f.name_norm, s.normalized \
         FROM files f LEFT JOIN subjects s ON s.id = f.subject_id",
    );
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    if let Some(sid) = subject_id {
        clauses.push("f.subject_id = ?".to_string());
        params.push(Value::Integer(sid));
    }
    if unclassified_only {
        clauses.push("f.subject_id IS NULL".to_string());
    }
    if let Some(k) = kind {
        clauses.push("f.kind = ?".to_string());
        params.push(Value::Text(k.to_string()));
    }
    if !clauses.is_empty() {
        sql.push_str(&format!(" WHERE {}", clauses.join(" AND ")));
    }
    sql.push_str(" ORDER BY f.imported_at DESC, f.id DESC");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let raw = stmt
        .query_map(params_from_iter(params.iter()), |r| {
            Ok((
                SearchRow {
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
                },
                r.get::<_, String>(11)?,
                r.get::<_, Option<String>>(12)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    let mut tags_by_file: std::collections::HashMap<i64, Vec<String>> =
        std::collections::HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT ftg.file_id, tgt.normalized FROM file_tags ftg \
                 JOIN tags tgt ON tgt.id = ftg.tag_id ORDER BY ftg.file_id",
            )
            .map_err(|e| e.to_string())?;
        let tag_rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for (file_id, tag_key) in tag_rows {
            tags_by_file.entry(file_id).or_default().push(tag_key);
        }
    }

    Ok(raw
        .into_iter()
        .map(|(row, name_key, subject_norm)| {
            let subject_key = subject_norm
                .unwrap_or_else(|| match_key(row.subject.as_deref().unwrap_or_default()));
            let note_key = match_key(&row.note);
            let kind_key = match_key(row.kind.as_deref().unwrap_or_default());
            let tag_keys = tags_by_file.remove(&row.id).unwrap_or_default();
            CandidateRow {
                row,
                name_key,
                subject_key,
                note_key,
                kind_key,
                tag_keys,
            }
        })
        .collect())
}

fn filtered_candidates(
    conn: &Connection,
    query: &str,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
) -> Result<(Vec<CandidateRow>, Vec<Token>), String> {
    let tokens = query_tokens(query);
    let candidates = fetch_candidates(conn, subject_id, kind, unclassified_only)?;
    let filtered = candidates
        .into_iter()
        .filter(|cand| tokens.iter().all(|tok| token_matches(cand, tok)))
        .collect();
    Ok((filtered, tokens))
}

pub fn search(
    conn: &Connection,
    query: &str,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
    limit: i64,
) -> Result<Vec<SearchRow>, String> {
    let (mut rows, tokens) = filtered_candidates(conn, query, subject_id, kind, unclassified_only)?;
    // Prefix match on the first token ranks first; the stable
    // sort keeps the newest-first order inside each rank.
    let first_text = tokens.first().map(|t| t.text.as_str());
    rows.sort_by_key(|cand| match first_text {
        Some(text) if cand.name_key.starts_with(text) => 0,
        _ => 1,
    });
    let mut out: Vec<SearchRow> = rows.into_iter().map(|cand| cand.row).collect();
    if limit >= 0 {
        out.truncate(limit as usize);
    }
    Ok(out)
}

pub fn search_total(
    conn: &Connection,
    query: &str,
    subject_id: Option<i64>,
    kind: Option<&str>,
    unclassified_only: bool,
) -> Result<i64, String> {
    let (rows, _) = filtered_candidates(conn, query, subject_id, kind, unclassified_only)?;
    Ok(rows.len() as i64)
}

pub fn unclassified_count(conn: &Connection) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM files WHERE subject_id IS NULL",
        [],
        |r| r.get(0),
    )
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
        debug_assert!(
            conn.query_row("SELECT COUNT(*) FROM files WHERE chapter = 5", [], |r| r
                .get::<_, i64>(0))
                .unwrap()
                >= 1
        );
        let rows = search(&conn, "فصل ۵", None, None, false, 300).unwrap();
        assert!(rows.iter().any(|r| r.chapter == Some(5)));
        let total = search_total(&conn, "فصل ۵", None, None, false).unwrap();
        assert_eq!(total as usize, rows.len());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tokenize_folds_tokens_past_eighth_into_last() {
        let toks = tokenize(&match_key(
            "one two three four five six seven eight nine ten ویژه",
        ));
        assert_eq!(toks.len(), MAX_TOKENS);
        let last = &toks[MAX_TOKENS - 1];
        assert!(last.text.contains("eight"), "folded: {}", last.text);
        assert!(last.text.contains("ten"), "folded: {}", last.text);
        assert!(last.text.contains("ویژه"), "folded: {}", last.text);
    }

    #[test]
    fn tokenize_bounds_total_query_length() {
        let mut long = String::new();
        for _ in 0..600 {
            long.push_str("واژه ");
        }
        long.push_str("نشانویژه");
        let toks = tokenize(&match_key(&long));
        let joined: String = toks
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            !joined.contains("نشانویژه"),
            "tokens past the length bound are not carried: {joined}"
        );
    }

    #[test]
    fn search_matches_note_after_normalizing_both_sides() {
        let (base, conn) = setup("note-norm");
        // Arabic-letter spelling in the stored note, Persian
        // spelling in the query: both sides normalize, so the
        // note matches (a raw LIKE against the note would not).
        conn.execute(
            "UPDATE files SET note = 'يادداشت كتابخانه' WHERE chapter = 5",
            [],
        )
        .unwrap();
        let rows = search(&conn, "یادداشت کتابخانه", None, None, false, 300).unwrap();
        assert!(rows.iter().any(|r| r.chapter == Some(5)), "rows: {rows:?}");
        let total = search_total(&conn, "یادداشت کتابخانه", None, None, false).unwrap();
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
            .query_row(
                "SELECT id FROM subjects WHERE name = 'ریاضی'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let math = search(&conn, "", Some(math_subject), None, false, 300).unwrap();
        assert_eq!(math.len(), 3);
        let arabic = search(&conn, "رياضي", None, None, false, 300).unwrap();
        assert_eq!(arabic.len(), 3);
        let _ = std::fs::remove_dir_all(&base);
    }
}
