//! Content-based metadata detection (تشخیص فراداده از متن فایل).
//!
//! Opt-in only (settings `detect_from_content`, off by default). Reads
//! a small sample — the first content streams of a PDF (title first),
//! the first body parts of an Office zip, or the head of a text file —
//! and scores subject/chapter/lesson/kind evidence with the Python
//! app's weights and bands. The result is a suggestion for the review
//! dialog; nothing here writes to the catalog, and a detection failure
//! can never fail an import (every path falls back to "").

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use super::normalize::match_key;
use super::pdftext;
use super::suggest::{
    active_subjects, count_phrase, find_phrase_positions, parse_number, KIND_HINTS, NUMBER_WORDS,
    SUBJECT_ALIASES,
};

pub const SAMPLE_CHARS: usize = 4000;
const PDF_SAMPLE_BYTES: usize = 4 * 1024 * 1024;
const TEXT_SAMPLE_BYTES: usize = 256 * 1024;
const OFFICE_PART_BYTES: usize = 512 * 1024;
const MIN_LETTERS: usize = 10;

const MIN_SCORE: f64 = 0.40;
const MEDIUM_SCORE: f64 = 0.55;
const HIGH_SCORE: f64 = 0.75;
const TIE_MARGIN: f64 = 0.10;
const TITLE_ZONE_CHARS: usize = 300;

const W_SUBJECT_TEXT: f64 = 0.60;
const W_SUBJECT_TITLE: f64 = 0.15;
const W_SUBJECT_REPEAT: f64 = 0.10;
const W_SUBJECT_REPEAT_CAP: f64 = 0.20;
const W_SUBJECT_NAME: f64 = 0.35;
const W_TEXT_NUMBER: f64 = 0.75;
const W_NAME_NUMBER: f64 = 0.50;
const W_KIND_TEXT: f64 = 0.65;
const W_KIND_NAME: f64 = 0.45;

const TEXT_SUFFIXES: [&str; 5] = [".txt", ".md", ".csv", ".json", ".log"];

const OFFICE_PARTS_DOCX: [&str; 2] = ["docProps/core.xml", "word/document.xml"];
const OFFICE_PARTS_PPTX: [&str; 3] = [
    "docProps/core.xml",
    "ppt/slides/slide1.xml",
    "ppt/slides/slide2.xml",
];
const OFFICE_PARTS_ODF: [&str; 2] = ["meta.xml", "content.xml"];

#[derive(Debug, Clone, Default)]
pub struct Detection {
    pub subject: Option<String>,
    pub chapter: Option<i64>,
    pub lesson: Option<i64>,
    pub kind: Option<String>,
    pub confidence: f64,
    pub field_confidence: HashMap<String, f64>,
    pub source: String,
    pub ambiguous: Vec<String>,
}

/// The UI's confidence word for a score: high / medium / low / none.
pub fn confidence_band(score: f64) -> &'static str {
    if score >= HIGH_SCORE {
        "high"
    } else if score >= MEDIUM_SCORE {
        "medium"
    } else if score >= MIN_SCORE {
        "low"
    } else {
        "none"
    }
}

fn readable(text: &str) -> bool {
    !text.is_empty() && text.chars().filter(|c| c.is_alphabetic()).count() >= MIN_LETTERS
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn suffix_of(path: &Path) -> String {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

/// Read a small text sample from a file; "" when there is none.
/// Never raises: detection is a bonus, not a requirement.
pub fn sample_text(path: &Path) -> String {
    sample_text_inner(path, &suffix_of(path))
}

/// Sample a file whose on-disk name carries no usable extension
/// (an importer temp copy), taking the format from the original
/// file name instead. The content read is still the file at
/// `path` itself.
pub fn sample_text_named(path: &Path, original_name: &str) -> String {
    let named = suffix_of(Path::new(original_name));
    if named.is_empty() {
        sample_text(path)
    } else {
        sample_text_inner(path, &named)
    }
}

fn sample_text_inner(path: &Path, suffix: &str) -> String {
    let result = if TEXT_SUFFIXES.contains(&suffix) {
        read_text_file(path)
    } else if suffix == ".pdf" {
        read_pdf_sample(path)
    } else if suffix == ".docx" {
        read_office_sample(path, &OFFICE_PARTS_DOCX)
    } else if suffix == ".pptx" {
        read_office_sample(path, &OFFICE_PARTS_PPTX)
    } else if suffix == ".odt" || suffix == ".odp" {
        read_office_sample(path, &OFFICE_PARTS_ODF)
    } else {
        String::new()
    };
    truncate_chars(&result, SAMPLE_CHARS)
}

/// First characters of a plain-text file (UTF-8 tolerant, then Latin-1).
fn read_text_file(path: &Path) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut raw: Vec<u8> = Vec::new();
    if file
        .take(TEXT_SAMPLE_BYTES as u64)
        .read_to_end(&mut raw)
        .is_err()
    {
        return String::new();
    }
    let capped = raw.len() == TEXT_SAMPLE_BYTES;
    let bytes: &[u8] = if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &raw[3..]
    } else {
        &raw
    };
    match std::str::from_utf8(bytes) {
        Ok(text) => truncate_chars(text, SAMPLE_CHARS),
        Err(e) => {
            let valid = e.valid_up_to();
            if capped && valid >= bytes.len().saturating_sub(3) {
                let text = String::from_utf8_lossy(&bytes[..valid]);
                truncate_chars(&text, SAMPLE_CHARS)
            } else {
                // Latin-1 fallback: every byte becomes its code point.
                let text: String = bytes.iter().map(|b| *b as char).collect();
                truncate_chars(&text, SAMPLE_CHARS)
            }
        }
    }
}

fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            // entity reference until ';' (bounded scan)
            let semi = (i + 1..(i + 12).min(chars.len())).find(|&j| chars[j] == ';');
            if let Some(semi) = semi {
                let entity: String = chars[i + 1..semi].iter().collect();
                let replacement: Option<String> = match entity.as_str() {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    _ => {
                        if let Some(dec) = entity.strip_prefix('#') {
                            let code = if let Some(hex) = dec.strip_prefix(['x', 'X']) {
                                u32::from_str_radix(hex, 16).ok()
                            } else {
                                dec.parse::<u32>().ok()
                            };
                            code.and_then(char::from_u32).map(|c| c.to_string())
                        } else {
                            None
                        }
                    }
                };
                if let Some(rep) = replacement {
                    out.push_str(&rep);
                    i = semi + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn read_office_sample(path: &Path, parts: &[&str]) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return String::new();
    };
    let mut pieces: Vec<String> = Vec::new();
    for part in parts {
        let Ok(entry) = archive.by_name(part) else {
            continue;
        };
        let mut raw: Vec<u8> = Vec::new();
        if entry
            .take(OFFICE_PART_BYTES as u64)
            .read_to_end(&mut raw)
            .is_err()
        {
            continue;
        }
        let raw_text = String::from_utf8_lossy(&raw).into_owned();
        if *part == "docProps/core.xml" || *part == "meta.xml" {
            if let Some(start) = raw_text.find("<dc:title>") {
                let after = &raw_text[start + "<dc:title>".len()..];
                if let Some(end) = after.find("</dc:title>") {
                    let title = html_unescape(&after[..end]);
                    let title = title.trim().to_string();
                    if !title.is_empty() {
                        pieces.push(title);
                    }
                }
            }
            continue;
        }
        // Strip XML tags; paragraph/run ends become spaces so words
        // don't glue together.
        let mut text = String::with_capacity(raw_text.len());
        let mut chars = raw_text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '<' {
                text.push(' ');
                for inner in chars.by_ref() {
                    if inner == '>' {
                        break;
                    }
                }
            } else {
                text.push(c);
            }
        }
        pieces.push(html_unescape(&text));
        if pieces.iter().map(|p| p.chars().count()).sum::<usize>() >= SAMPLE_CHARS {
            break;
        }
    }
    truncate_chars(
        &pieces
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        SAMPLE_CHARS,
    )
}

fn read_pdf_sample(path: &Path) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut data: Vec<u8> = Vec::new();
    if file
        .take(PDF_SAMPLE_BYTES as u64)
        .read_to_end(&mut data)
        .is_err()
    {
        return String::new();
    }
    // /Title first so it lands in the title zone; the body follows.
    let title = pdftext::pdf_title(&data);
    let body = pdftext::stream_text(&data, SAMPLE_CHARS);
    let joined = [title, body]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    truncate_chars(&joined, SAMPLE_CHARS)
}

/// (match key, display name) pairs for the allowed vocabulary,
/// longest first; aliases ride along when their canonical is present.
fn subject_pairs(subjects: &[String]) -> Vec<(String, String)> {
    let names: Vec<String> = if subjects.is_empty() {
        active_subjects(&[])
    } else {
        subjects.to_vec()
    };
    let mut pairs: Vec<(String, String)> = names
        .iter()
        .map(|name| (match_key(name), name.clone()))
        .collect();
    let known: HashSet<String> = names.iter().map(|n| match_key(n)).collect();
    for (alias, canonical) in SUBJECT_ALIASES {
        if known.contains(&match_key(canonical)) {
            pairs.push((match_key(alias), canonical.to_string()));
        }
    }
    pairs.sort_by_key(|(key, _)| std::cmp::Reverse(key.chars().count()));
    pairs
}

fn subject_scores(
    text_key: &str,
    name_key: &str,
    pairs: &[(String, String)],
) -> HashMap<String, f64> {
    let mut scores: HashMap<String, f64> = HashMap::new();
    for (key, name) in pairs {
        let in_text = count_phrase(text_key, key);
        let in_name = count_phrase(name_key, key);
        if in_text == 0 && in_name == 0 {
            continue;
        }
        let mut score = 0.0f64;
        if in_text > 0 {
            score += W_SUBJECT_TEXT;
            score += (W_SUBJECT_REPEAT * (in_text - 1) as f64).min(W_SUBJECT_REPEAT_CAP);
            let first_pos_chars = text_key
                .find(key.as_str())
                .map(|byte_idx| text_key[..byte_idx].chars().count());
            if let Some(pos) = first_pos_chars {
                if pos < TITLE_ZONE_CHARS {
                    score += W_SUBJECT_TITLE;
                }
            }
        }
        if in_name > 0 {
            score += W_SUBJECT_NAME;
        }
        let entry = scores.entry(name.clone()).or_insert(0.0);
        *entry = entry.max(score.min(1.0));
    }
    scores
}

/// Highest score above the floor; (None, 0, tied) when two are tied.
fn pick_subject(scores: &HashMap<String, f64>) -> (Option<String>, f64, bool) {
    let mut ranked: Vec<(&String, &f64)> = scores.iter().collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
    let Some((top_name, top_score)) = ranked.first() else {
        return (None, 0.0, false);
    };
    if **top_score < MIN_SCORE {
        return (None, 0.0, false);
    }
    if ranked.len() > 1 && (*top_score - *ranked[1].1) < TIE_MARGIN {
        return (None, 0.0, true);
    }
    (Some((*top_name).clone()), **top_score, false)
}

/// All «فصل N» digit hits (position, number) with whole-word-before guard.
fn digit_hits(text_key: &str, label: &str) -> Vec<(usize, i64)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < text_key.len() {
        let Some(rel) = text_key[from..].find(label) else {
            break;
        };
        let pos = from + rel;
        let before_ok = text_key[..pos]
            .chars()
            .last()
            .map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
        if before_ok {
            let rest = text_key[pos + label.len()..].trim_start_matches(' ');
            let digit_len = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            if (1..=2).contains(&digit_len) {
                if let Ok(n) = rest[..digit_len].parse::<i64>() {
                    if (1..=40).contains(&n) {
                        out.push((pos, n));
                    }
                }
            }
        }
        from = pos + label.len();
    }
    out
}

/// The «فصل N» a page is ABOUT: most frequent number wins; ties go to
/// the filename's number when tied, else the earliest occurrence.
fn majority_number(text_key: &str, label: &str, name_hint: Option<i64>) -> Option<i64> {
    if text_key.is_empty() {
        return None;
    }
    let mut hits: Vec<(usize, i64)> = digit_hits(text_key, label);

    let mut words: Vec<(&str, i64)> = NUMBER_WORDS.to_vec();
    words.sort_by_key(|(w, _)| std::cmp::Reverse(w.chars().count()));
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for (word, number) in words {
        let phrase = format!("{label} {word}");
        for (s, e) in find_phrase_positions(text_key, &phrase) {
            if taken.iter().any(|(ts, te)| s >= *ts && s < *te) {
                continue;
            }
            taken.push((s, e));
            hits.push((s, number));
        }
    }
    if hits.is_empty() {
        return None;
    }
    let mut counts: HashMap<i64, usize> = HashMap::new();
    let mut first: HashMap<i64, usize> = HashMap::new();
    for (pos, number) in hits {
        *counts.entry(number).or_insert(0) += 1;
        let entry = first.entry(number).or_insert(pos);
        *entry = (*entry).min(pos);
    }
    let best = *counts.values().max().unwrap_or(&0);
    let mut tied: Vec<i64> = counts
        .iter()
        .filter(|(_, c)| **c == best)
        .map(|(n, _)| *n)
        .collect();
    if let Some(hint) = name_hint {
        if tied.contains(&hint) {
            return Some(hint);
        }
    }
    tied.sort_by_key(|n| first[n]);
    tied.first().copied()
}

fn field_number(text_key: &str, label: &str) -> Option<i64> {
    parse_number(text_key, label)
}

/// (kind, score, came_from_text) — text beats the filename.
fn kind_evidence(text_key: &str, name_key: &str) -> (Option<String>, f64, bool) {
    for (hint, kind) in KIND_HINTS {
        let hint_key = match_key(hint);
        if !hint_key.is_empty() && count_phrase(text_key, &hint_key) > 0 {
            return (Some(kind.to_string()), W_KIND_TEXT, true);
        }
    }
    for (hint, kind) in KIND_HINTS {
        let hint_key = match_key(hint);
        if !hint_key.is_empty() && count_phrase(name_key, &hint_key) > 0 {
            return (Some(kind.to_string()), W_KIND_NAME, false);
        }
    }
    (None, 0.0, false)
}

/// Infer subject / chapter / lesson / kind from a text sample plus the
/// filename stem. `subjects` is the active vocabulary (library ∪
/// defaults, see `suggest::active_subjects`).
pub fn detect(sample: &str, filename_stem: &str, subjects: &[String]) -> Detection {
    let text_key_owned;
    let text_key: &str = if readable(sample) {
        text_key_owned = match_key(sample);
        &text_key_owned
    } else {
        ""
    };
    let name_key = match_key(filename_stem);
    let pairs = subject_pairs(subjects);

    let mut out = Detection::default();
    let mut used_text = false;

    // --- subject (درس) ---
    let scores = subject_scores(text_key, &name_key, &pairs);
    let (name, score, tied) = pick_subject(&scores);
    if tied {
        out.ambiguous.push("subject".to_string());
    } else if let Some(name) = name {
        used_text =
            used_text || (!text_key.is_empty() && count_phrase(text_key, &match_key(&name)) > 0);
        out.field_confidence
            .insert("subject".to_string(), (score * 100.0).round() / 100.0);
        out.subject = Some(name);
    }

    // --- chapter / lesson numbers ---
    for (field, label) in [("chapter", "فصل"), ("lesson", "درس")] {
        let name_hint = field_number(&name_key, label);
        match majority_number(text_key, label, name_hint) {
            Some(from_text) => {
                if field == "chapter" {
                    out.chapter = Some(from_text);
                } else {
                    out.lesson = Some(from_text);
                }
                out.field_confidence
                    .insert(field.to_string(), W_TEXT_NUMBER);
                used_text = true;
            }
            None => {
                if let Some(from_name) = name_hint {
                    if field == "chapter" {
                        out.chapter = Some(from_name);
                    } else {
                        out.lesson = Some(from_name);
                    }
                    out.field_confidence
                        .insert(field.to_string(), W_NAME_NUMBER);
                }
            }
        }
    }

    // --- kind (نوع) ---
    let (kind, kind_score, kind_from_text) = kind_evidence(text_key, &name_key);
    if let Some(kind) = kind {
        out.field_confidence.insert("kind".to_string(), kind_score);
        out.kind = Some(kind);
        used_text = used_text || kind_from_text;
    }

    let confidence = out
        .field_confidence
        .values()
        .copied()
        .fold(0.0f64, f64::max);
    out.confidence = (confidence * 100.0).round() / 100.0;
    out.source = if used_text {
        "content".to_string()
    } else if !out.field_confidence.is_empty() {
        "filename".to_string()
    } else {
        "none".to_string()
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::pdftext;
    use std::io::Write;

    #[test]
    fn detects_subject_and_chapter_from_text() {
        let sample = "علوم تجربی فصل ۳ — مقدمه. در این فصل علوم تجربی درباره‌ی گیاهان صحبت می‌کند. علوم تجربی فصل ۳";
        let d = detect(sample, "سند", &active_subjects(&[]));
        assert_eq!(d.subject.as_deref(), Some("علوم تجربی"));
        assert_eq!(d.chapter, Some(3));
        assert_eq!(d.source, "content");
        assert_eq!(confidence_band(d.confidence), "high");
    }

    #[test]
    fn filename_only_subject_is_below_the_floor() {
        // 0.35 from the filename alone never clears the 0.40 floor.
        let d = detect("", "جزوه ریاضی فصل ۲", &active_subjects(&[]));
        assert_eq!(d.subject, None);
        assert_eq!(d.chapter, Some(2));
        assert_eq!(d.source, "filename");
    }

    #[test]
    fn tied_subjects_are_ambiguous() {
        let sample = "ریاضی علوم تجربی هر دو درس مهمی هستند و هر سال امتحان دارند";
        let d = detect(sample, "سند", &active_subjects(&[]));
        assert_eq!(d.subject, None);
        assert!(d.ambiguous.contains(&"subject".to_string()));
    }

    #[test]
    fn pdf_sample_combines_title_and_body() {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all("(علوم تجربی فصل ۲) Tj (متن بدنه علوم تجربی) Tj".as_bytes())
            .unwrap();
        let compressed = encoder.finish().unwrap();
        let mut pdf: Vec<u8> = Vec::new();
        pdf.extend_from_slice("%PDF-1.4\n/Title (علوم تجربی)\nstream\n".as_bytes());
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\n");
        let tmp =
            std::env::temp_dir().join(format!("darspack-detecttest-{}.pdf", std::process::id()));
        std::fs::write(&tmp, &pdf).unwrap();
        let sample = sample_text(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert!(sample.contains("علوم تجربی"), "sample: {sample}");
        let d = detect(&sample, "سند", &active_subjects(&[]));
        assert_eq!(d.subject.as_deref(), Some("علوم تجربی"));
        assert_eq!(d.chapter, Some(2));
        let _ = pdftext::pdf_title(&pdf); // exercised via sample_text already
    }

    #[test]
    fn sample_text_named_reads_temp_copy_by_original_name() {
        // An importer temp copy has no extension of its own; the
        // sample is still read from that copy, formatted by the
        // original name.
        let tmp = std::env::temp_dir().join(format!("darspack-detectnamed-{}", std::process::id()));
        std::fs::write(&tmp, "علوم تجربی فصل ۲ — متن نمونه برای تشخیص").unwrap();
        let sample = sample_text_named(&tmp, "جزوه علوم.txt");
        let _ = std::fs::remove_file(&tmp);
        assert!(sample.contains("علوم تجربی"), "sample: {sample}");
        let d = detect(&sample, "جزوه علوم", &active_subjects(&[]));
        assert_eq!(d.chapter, Some(2));
    }

    #[test]
    fn office_sample_reads_title_and_body() {
        let tmp =
            std::env::temp_dir().join(format!("darspack-detecttest-{}.docx", std::process::id()));
        {
            let file = std::fs::File::create(&tmp).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("docProps/core.xml", options).unwrap();
            zip.write_all("<cp:core><dc:title>علوم تجربی</dc:title></cp:core>".as_bytes())
                .unwrap();
            zip.start_file("word/document.xml", options).unwrap();
            zip.write_all(
                "<w:document><w:p><w:r><w:t>فصل ۲ و آزمایش علوم تجربی</w:t></w:r></w:p></w:document>"
                    .as_bytes(),
            )
            .unwrap();
            zip.finish().unwrap();
        }
        let sample = sample_text(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert!(sample.contains("علوم تجربی"), "sample: {sample}");
        let d = detect(&sample, "سند", &active_subjects(&[]));
        assert_eq!(d.subject.as_deref(), Some("علوم تجربی"));
    }
}
