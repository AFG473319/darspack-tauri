//! Metadata suggestions from Persian filenames (پیشنهاد فراداده).
//!
//! Port of the Python app's `core/suggest.py` (via darspack-mobile's
//! TypeScript port): subjects and chapter/lesson numbers match as WHOLE
//! WORDS (longest first, ordinals included), short subject aliases only
//! count when their canonical name is in the active subject list, and
//! learned token→subject votes help when the fixed list misses.
//!
//! Every value is a suggestion for the classification review; nothing
//! here ever writes a stored subject. The importer stores only
//! chapter/lesson/kind hints — the subject is applied only when the
//! user confirms it in the review dialog (classification-first).

use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

use super::normalize::{latin_digits, match_key};

/// Default subject list (فهرست دروس دوره اول متوسطه). The canonical
/// science subject is «علوم تجربی» (the official textbook name); bare
/// «علوم» works through SUBJECT_ALIASES instead.
pub const DEFAULT_SUBJECTS: [&str; 17] = [
    "ریاضی",
    "علوم تجربی",
    "زیست\u{200C}شناسی",
    "شیمی",
    "فیزیک",
    "زمین\u{200C}شناسی",
    "فارسی",
    "عربی",
    "دینی",
    "انگلیسی",
    "مطالعات اجتماعی",
    "هنر",
    "کار و فناوری",
    "تربیت بدنی",
    "آمادگی دفاعی",
    "سلامت و بهداشت",
    "تفکر و سبک زندگی",
];

/// Short forms students actually type. An alias only counts when its
/// canonical name is in the active subject list.
pub(crate) const SUBJECT_ALIASES: [(&str, &str); 6] = [
    ("ریاضیات", "ریاضی"),
    ("علوم", "علوم تجربی"),
    ("اجتماعی", "مطالعات اجتماعی"),
    ("زبان انگلیسی", "انگلیسی"),
    ("سبک زندگی", "تفکر و سبک زندگی"),
    ("زیست", "زیست\u{200C}شناسی"),
];

/// Keyword → file kind. Keys are matched after normalization; insertion
/// order matters — the first matching hint wins.
pub(crate) const KIND_HINTS: [(&str, &str); 18] = [
    ("نمونه سوال", "نمونه\u{200C}سوال"),
    ("نمونه سوالات", "نمونه\u{200C}سوال"),
    ("امتحان", "نمونه\u{200C}سوال"),
    ("آزمون", "نمونه\u{200C}سوال"),
    ("بانک سوال", "نمونه\u{200C}سوال"),
    ("سوالات", "نمونه\u{200C}سوال"),
    ("سوال", "نمونه\u{200C}سوال"),
    ("تست", "نمونه\u{200C}سوال"),
    ("جزوه", "جزوه"),
    ("خلاصه", "جزوه"),
    ("جزوات", "جزوه"),
    ("مرور", "جزوه"),
    ("جمع بندی", "جزوه"),
    ("فرمول", "جزوه"),
    ("کاربرگ", "کاربرگ"),
    ("ورقه", "کاربرگ"),
    ("تکلیف", "تکلیف"),
    ("تمرین", "تکلیف"),
];

/// Cardinals + ordinals («فصل سه», «فصل سوم» next to «فصل ۳»).
pub(crate) const NUMBER_WORDS: [(&str, i64); 23] = [
    ("یک", 1),
    ("دو", 2),
    ("سه", 3),
    ("چهار", 4),
    ("پنج", 5),
    ("شش", 6),
    ("هفت", 7),
    ("هشت", 8),
    ("نه", 9),
    ("ده", 10),
    ("یازده", 11),
    ("دوازده", 12),
    ("یکم", 1),
    ("اول", 1),
    ("دوم", 2),
    ("سوم", 3),
    ("چهارم", 4),
    ("پنجم", 5),
    ("ششم", 6),
    ("هفتم", 7),
    ("هشتم", 8),
    ("نهم", 9),
    ("دهم", 10),
];

const GRADES: [&str; 3] = ["نهم", "هشتم", "هفتم"];
const MAX_CHAPTER: i64 = 40;

const CAMERA_PREFIXES: [&str; 7] = ["img", "dsc", "scan", "photo", "screenshot", "vid", "doc"];

#[derive(Debug, Clone, Default)]
pub struct Suggestion {
    pub subject: Option<String>,
    pub chapter: Option<i64>,
    pub lesson: Option<i64>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LearnedHint {
    pub subject: String,
    pub hits: i64,
}

/// File name without its extension (the part suggestions are read from).
pub fn stem_of(name: &str) -> &str {
    let clean = name.trim_end_matches(['/', '\\']);
    let base = clean.rsplit(['/', '\\']).next().unwrap_or(clean);
    match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Whole-phrase occurrence check on match-keyed text: never inside a
/// longer word («هنر» must not match inside «هنرمند»).
pub fn has_phrase(haystack: &str, phrase: &str) -> bool {
    if haystack.is_empty() || phrase.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(rel) = haystack[from..].find(phrase) {
        let idx = from + rel;
        let before_ok = haystack[..idx]
            .chars()
            .last()
            .map_or(true, |c| !is_word_char(c));
        let after_idx = idx + phrase.len();
        let after_ok = haystack[after_idx..]
            .chars()
            .next()
            .map_or(true, |c| !is_word_char(c));
        if before_ok && after_ok {
            return true;
        }
        from = idx + phrase.len();
    }
    false
}

/// Byte offsets of every whole-phrase occurrence (see `has_phrase`).
pub(crate) fn find_phrase_positions(haystack: &str, phrase: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if haystack.is_empty() || phrase.is_empty() {
        return out;
    }
    let mut from = 0;
    while let Some(rel) = haystack[from..].find(phrase) {
        let idx = from + rel;
        let before_ok = haystack[..idx]
            .chars()
            .last()
            .map_or(true, |c| !is_word_char(c));
        let after_idx = idx + phrase.len();
        let after_ok = haystack[after_idx..]
            .chars()
            .next()
            .map_or(true, |c| !is_word_char(c));
        if before_ok && after_ok {
            out.push((idx, after_idx));
        }
        from = idx + phrase.len();
    }
    out
}

/// How many whole-phrase occurrences a match-keyed text holds.
pub(crate) fn count_phrase(haystack: &str, phrase: &str) -> usize {
    find_phrase_positions(haystack, phrase).len()
}

/// All whole-word «فصل N» / «درس N» digit hits (1–2 digits; a number
/// that runs to 3+ digits, or a label glued to a letter, is no hit).
fn scan_digit_numbers(key: &str, label: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < key.len() {
        let Some(rel) = key[from..].find(label) else {
            break;
        };
        let pos = from + rel;
        let before_ok = key[..pos].chars().last().map_or(true, |c| !is_word_char(c));
        if before_ok {
            let after = key[pos + label.len()..].trim_start_matches(' ');
            let digits_len = after.chars().take_while(|c| c.is_ascii_digit()).count();
            if (1..=2).contains(&digits_len) {
                if let Ok(n) = after[..digits_len].parse::<i64>() {
                    out.push(n);
                }
            }
        }
        from = pos + label.len();
    }
    out
}

/// «فصل ۳» / «فصل سه» / «فصل سوم» in match-keyed text → 1..=MAX_CHAPTER.
/// A digit hit decides alone (out-of-range digit → None, no word fallback).
pub(crate) fn parse_number(key: &str, label: &str) -> Option<i64> {
    if key.is_empty() {
        return None;
    }
    if let Some(digit) = scan_digit_numbers(key, label).first() {
        return if *digit >= 1 && *digit <= MAX_CHAPTER {
            Some(*digit)
        } else {
            None
        };
    }
    let mut words: Vec<(&str, i64)> = NUMBER_WORDS.to_vec();
    words.sort_by_key(|(w, _)| std::cmp::Reverse(w.chars().count()));
    for (word, num) in words {
        if has_phrase(key, &format!("{label} {word}")) {
            return Some(num);
        }
    }
    None
}

/// The subjects suggestions may pick: the library's own plus the defaults
/// (a library name wins over a default with the same match key).
pub fn active_subjects(library_names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for name in library_names
        .iter()
        .map(|s| s.as_str())
        .chain(DEFAULT_SUBJECTS.iter().copied())
    {
        let key = match_key(name);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(name.to_string());
    }
    out
}

/// Tokens that say nothing about a subject and must never be learned.
/// Input is one already match-keyed token.
pub fn is_hint_stopword(key: &str) -> bool {
    if key.is_empty() || key.chars().count() < 3 {
        return true;
    }
    if key.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if matches!(key, "فصل" | "درس" | "جزوه") {
        return true;
    }
    if NUMBER_WORDS.iter().any(|(w, _)| *w == key) {
        return true;
    }
    if GRADES.contains(&key) {
        return true;
    }
    for (hint, _) in KIND_HINTS {
        let hint_key = match_key(hint);
        if key == hint_key || hint_key.split_whitespace().any(|part| part == key) {
            return true;
        }
    }
    CAMERA_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Bounds on learned-vote growth: tokens voted per filename, the
/// length of one voted token, the stored hit count, and the rows
/// and hints the loader will read back. Legitimate filenames sit
/// far below these; the caps only keep a hostile or hand-edited
/// value from growing the table or the loaded map without limit.
const MAX_VOTE_TOKENS: usize = 32;
const MAX_VOTE_TOKEN_CHARS: usize = 64;
const MAX_VOTE_HITS: i64 = 1_000_000;
const MAX_LEARNED_ROWS: usize = 8192;
const MAX_LEARNED_TOKENS: usize = 4096;

/// Record one confirmed token→subject vote for every learnable token in
/// the filename stem. Called from the metadata edit path when (and only
/// when) the user confirms a subject.
pub fn vote_tokens(
    conn: &Connection,
    original_name: &str,
    subject_id: i64,
) -> Result<(), rusqlite::Error> {
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let key = match_key(stem_of(original_name));
    for token in key.split_whitespace().take(MAX_VOTE_TOKENS) {
        if token.chars().count() > MAX_VOTE_TOKEN_CHARS || is_hint_stopword(token) {
            continue;
        }
        conn.execute(
            "INSERT INTO hint_votes(token, subject_id, hits, last_used) VALUES (?1, ?2, 1, ?3) \
             ON CONFLICT(token, subject_id) DO UPDATE SET \
             hits = MIN(hits + 1, ?4), last_used = excluded.last_used",
            params![token, subject_id, now, MAX_VOTE_HITS],
        )?;
    }
    Ok(())
}

/// Leader-margin view of the stored votes: a token's suggestion is its
/// leading subject with `hits` = margin over the runner-up (a tie
/// yields no entry).
pub fn load_learned_hints(
    conn: &Connection,
) -> Result<HashMap<String, LearnedHint>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT hv.token, s.name, hv.hits FROM hint_votes hv \
         JOIN subjects s ON s.id = hv.subject_id \
         ORDER BY hv.hits DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![MAX_LEARNED_ROWS as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut tallies: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for (token, subject, hits) in rows {
        tallies.entry(token).or_default().push((subject, hits));
    }
    let mut out = HashMap::new();
    for (token, mut entries) in tallies {
        entries.sort_by(|a, b| b.1.cmp(&a.1));
        if let Some(top) = entries.first() {
            let runner_up = entries.get(1).map(|e| e.1).unwrap_or(0);
            let lead = top.1 - runner_up;
            if lead > 0 {
                out.insert(
                    token,
                    LearnedHint {
                        subject: top.0.clone(),
                        hits: lead,
                    },
                );
            }
        }
    }
    if out.len() > MAX_LEARNED_TOKENS {
        // Deterministic bound: keep the strongest leads, token
        // order breaking ties.
        let mut entries: Vec<(String, LearnedHint)> = out.into_iter().collect();
        entries.sort_by(|a, b| b.1.hits.cmp(&a.1.hits).then_with(|| a.0.cmp(&b.0)));
        entries.truncate(MAX_LEARNED_TOKENS);
        out = entries.into_iter().collect();
    }
    Ok(out)
}

/// Suggest {subject, chapter, lesson, kind} from a filename stem.
/// `subjects` is the active list (see `active_subjects`).
pub fn suggest_from_filename(
    stem: &str,
    subjects: &[String],
    learned: &HashMap<String, LearnedHint>,
) -> Suggestion {
    let key = match_key(&latin_digits(stem));
    let mut out = Suggestion::default();
    if key.is_empty() {
        return out;
    }

    // Longest subject key first: «علوم تجربی» must beat shorter overlaps.
    let mut pairs: Vec<(String, String)> = subjects
        .iter()
        .map(|name| (name.clone(), match_key(name)))
        .filter(|(_, k)| !k.is_empty())
        .collect();
    pairs.sort_by_key(|(_, k)| std::cmp::Reverse(k.chars().count()));
    for (name, subj_key) in &pairs {
        if has_phrase(&key, subj_key) {
            out.subject = Some(name.clone());
            break;
        }
    }

    if out.subject.is_none() {
        let active: HashSet<&str> = subjects.iter().map(|s| s.as_str()).collect();
        let mut aliases: Vec<(&str, &str)> = SUBJECT_ALIASES.to_vec();
        aliases.sort_by_key(|(a, _)| std::cmp::Reverse(match_key(a).chars().count()));
        for (alias, canonical) in aliases {
            if active.contains(canonical) && has_phrase(&key, &match_key(alias)) {
                out.subject = Some(canonical.to_string());
                break;
            }
        }
    }

    out.chapter = parse_number(&key, "فصل");
    out.lesson = parse_number(&key, "درس");

    for (hint, kind) in KIND_HINTS {
        let hint_key = match_key(hint);
        if !hint_key.is_empty() && has_phrase(&key, &hint_key) {
            out.kind = Some(kind.to_string());
            break;
        }
    }

    // Learned token→subject memory (pre-fill only). Fires only when the
    // fixed list missed and confirms lead by ≥ 2.
    if out.subject.is_none() {
        for token in key.split_whitespace() {
            if token.chars().count() < 3 {
                continue;
            }
            if let Some(entry) = learned.get(token) {
                if entry.hits >= 2 {
                    out.subject = Some(entry.subject.clone());
                    break;
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Vec<String> {
        active_subjects(&[])
    }

    #[test]
    fn suggests_subject_chapter_kind_from_filename() {
        let s = suggest_from_filename("جزوه ریاضی فصل ۲", &defaults(), &HashMap::new());
        assert_eq!(s.subject.as_deref(), Some("ریاضی"));
        assert_eq!(s.chapter, Some(2));
        assert_eq!(s.kind.as_deref(), Some("جزوه"));
    }

    #[test]
    fn alias_and_word_numbers_work() {
        let s = suggest_from_filename("نمونه سوال علوم فصل سه", &defaults(), &HashMap::new());
        assert_eq!(s.subject.as_deref(), Some("علوم تجربی"));
        assert_eq!(s.chapter, Some(3));
        assert_eq!(s.kind.as_deref(), Some("نمونه\u{200C}سوال"));
    }

    #[test]
    fn ordinal_lesson_and_kind_hints() {
        let s = suggest_from_filename("کاربرگ زیست درس چهارم", &defaults(), &HashMap::new());
        assert_eq!(s.subject.as_deref(), Some("زیست\u{200C}شناسی"));
        assert_eq!(s.lesson, Some(4));
        assert_eq!(s.kind.as_deref(), Some("کاربرگ"));
    }

    #[test]
    fn whole_word_only_never_inside_longer_words() {
        // «هنر» inside «هنرمند» must not suggest the هنر subject.
        let s = suggest_from_filename("هنرمند و جزوه", &defaults(), &HashMap::new());
        assert_eq!(s.subject, None);
        // «فصلنامه» is not «فصل N».
        let s2 = suggest_from_filename("فصلنامه ریاضی", &defaults(), &HashMap::new());
        assert_eq!(s2.chapter, None);
        assert_eq!(s2.subject.as_deref(), Some("ریاضی"));
    }

    #[test]
    fn digit_bounds() {
        let s = suggest_from_filename("جزوه ریاضی فصل ۱۲۳", &defaults(), &HashMap::new());
        assert_eq!(s.chapter, None);
        let s2 = suggest_from_filename("جزوه ریاضی فصل ۱۲", &defaults(), &HashMap::new());
        assert_eq!(s2.chapter, Some(12));
    }

    #[test]
    fn learned_hint_fires_only_with_lead() {
        let mut learned = HashMap::new();
        learned.insert(
            "شیمی".to_string(),
            LearnedHint {
                subject: "شیمی".to_string(),
                hits: 2,
            },
        );
        // «شیمی» is itself a default subject, so use a token the fixed
        // list misses: the hint subject here stands in for a custom one.
        learned.insert(
            "ازمونک".to_string(),
            LearnedHint {
                subject: "مطالعات اجتماعی".to_string(),
                hits: 2,
            },
        );
        let s = suggest_from_filename("جزوه ازمونک", &defaults(), &learned);
        assert_eq!(s.subject.as_deref(), Some("مطالعات اجتماعی"));
    }

    #[test]
    fn kind_hint_matches_whole_word_only() {
        // «جزوه» inside the longer word «منجزوه» is no kind hint.
        let s = suggest_from_filename("منجزوه ریاضی", &defaults(), &HashMap::new());
        assert_eq!(s.kind, None);
        assert_eq!(s.subject.as_deref(), Some("ریاضی"));
        // As a whole word it still hints, as before.
        let s2 = suggest_from_filename("جزوه ریاضی", &defaults(), &HashMap::new());
        assert_eq!(s2.kind.as_deref(), Some("جزوه"));
    }

    #[test]
    fn vote_tokens_bounds_tokens_per_filename() {
        let dir = std::env::temp_dir().join(format!("darspack-votebounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut conn = crate::core::db::connect(&dir.join("catalog.db")).unwrap();
        crate::core::db::init_schema(&mut conn).unwrap();
        let subject = crate::core::db::get_or_create(&conn, "subjects", "ریاضی")
            .unwrap()
            .unwrap();
        let stem: Vec<String> = (0..100).map(|i| format!("واژه{i}")).collect();
        let name = format!("{}.txt", stem.join(" "));
        vote_tokens(&conn, &name, subject).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM hint_votes", [], |r| r.get(0))
            .unwrap();
        assert!(rows > 0 && rows <= MAX_VOTE_TOKENS as i64, "rows: {rows}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopwords_are_not_learnable() {
        assert!(is_hint_stopword("فصل"));
        assert!(is_hint_stopword("جزوه"));
        assert!(is_hint_stopword("123"));
        assert!(is_hint_stopword("img_2024")); // camera prefix
        assert!(!is_hint_stopword("ریاضیات")); // learnable token
    }
}
