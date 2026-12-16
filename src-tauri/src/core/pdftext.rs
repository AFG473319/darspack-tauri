//! Minimal PDF text scanning (متن PDF).
//!
//! Port of the Python app's `core/pdftext.py`: a school PDF exported
//! from Word keeps its text in FlateDecode content streams as
//! `(text) Tj` or `[(a) 10 (b)] TJ` operators. Reading those operators
//! covers the common case without a PDF library. Scanning stops early
//! — callers only need a snippet. An empty result is normal (a scanned
//! page is one big image, or CID glyph ids instead of characters):
//! callers treat `""` as «no text layer» and fall back gracefully.

use std::io::Read;

/// Per-stream ceiling for inflated bytes, sized like the 4 MiB PDF
/// sample cap at the call sites. Normal page streams fit well under
/// it; a tiny compressed stream can no longer expand without bound.
const MAX_INFLATED_BYTES: usize = 4 * 1024 * 1024;
/// Ceiling for inflated bytes scanned across the whole document,
/// so many streams cannot each expand up to the per-stream cap.
/// Scanning and parsing stay linear in this budget, never in the
/// inflated size of the input.
const MAX_TOTAL_INFLATED_BYTES: usize = MAX_INFLATED_BYTES;

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        // still allow from == len-needle handled by windows check below
        if from > haystack.len() {
            return None;
        }
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| from + rel)
}

fn decode_pdf_string(raw: &[u8]) -> String {
    if raw.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|b| *b as char).collect(),
    }
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a PDF literal string starting at the '(' at `start`.
/// Returns the raw inner bytes (escapes kept verbatim, like the
/// Python regex capture) and the index just past the closing ')'.
fn parse_literal(body: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    if body.get(start) != Some(&b'(') {
        return None;
    }
    let mut inner = Vec::new();
    let mut i = start + 1;
    while i < body.len() {
        match body[i] {
            b'\\' => {
                // keep the escape pair verbatim; only used to skip
                // over an escaped ')' when finding the terminator
                inner.push(body[i]);
                if i + 1 < body.len() {
                    inner.push(body[i + 1]);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            b')' => return Some((inner, i + 1)),
            b => {
                inner.push(b);
                i += 1;
            }
        }
    }
    None
}

fn unescape_pdf_literal(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() && matches!(raw[i + 1], b'(' | b')' | b'\\') {
            out.push(raw[i + 1]);
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

/// The document's /Title metadata, or "" — often correct in a
/// Word-exported PDF even when the body text is CID-garbled.
pub fn pdf_title(data: &[u8]) -> String {
    // Hex form first: /Title <FEFF…hex>
    // The scan is a single forward pass: once a hex form runs to
    // the end without '>' (or a literal runs to the end without
    // ')'), no later form of that kind can close either, and those
    // branches are skipped by flag instead of rescanning the rest
    // of the input at every occurrence.
    let mut search_from = 0;
    let mut hex_dead = false;
    let mut literal_dead = false;
    while let Some(pos) = find_bytes(data, b"/Title", search_from) {
        let mut i = pos + "/Title".len();
        while i < data.len() && matches!(data[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        match data.get(i) {
            Some(b'<') => {
                if hex_dead {
                    search_from = pos + 6;
                    continue;
                }
                let start = i + 1;
                let mut j = start;
                while j < data.len() && data[j] != b'>' {
                    j += 1;
                }
                if j >= data.len() {
                    hex_dead = true;
                    search_from = pos + 6;
                    continue;
                }
                let hex_digits: Vec<u8> = data[start..j]
                    .iter()
                    .copied()
                    .filter(|b| b.is_ascii_hexdigit())
                    .collect();
                let mut hex_digits = hex_digits;
                if hex_digits.len() % 2 == 1 {
                    hex_digits.push(b'0');
                }
                let mut bytes = Vec::new();
                let mut valid = true;
                for pair in hex_digits.chunks_exact(2) {
                    let hi = (pair[0] as char).to_digit(16);
                    let lo = (pair[1] as char).to_digit(16);
                    match (hi, lo) {
                        (Some(h), Some(l)) => bytes.push((h * 16 + l) as u8),
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
                if valid {
                    let text = decode_pdf_string(&bytes);
                    let cleaned = collapse_ws(&text);
                    if !cleaned.is_empty() {
                        return cleaned;
                    }
                }
                search_from = j + 1;
            }
            Some(b'(') => {
                if literal_dead {
                    search_from = pos + 6;
                    continue;
                }
                if let Some((inner, _)) = parse_literal(data, i) {
                    let unescaped = unescape_pdf_literal(&inner);
                    return collapse_ws(&decode_pdf_string(&unescaped));
                }
                literal_dead = true;
                search_from = pos + 6;
            }
            _ => {
                search_from = pos + 6;
            }
        }
    }
    String::new()
}

/// Join the text drawn by Tj/TJ operators, in stream order (all Tj
/// operators of a stream first, then its TJ arrays — like the Python
/// scanner). Stops once `max_chars * 2` characters are collected.
/// Both passes are single forward scans over at most
/// MAX_TOTAL_INFLATED_BYTES of inflated content: an unterminated
/// literal or array ends its pass instead of being retried at
/// every following position.
pub fn stream_text(data: &[u8], max_chars: usize) -> String {
    let mut chunks: Vec<String> = Vec::new();
    let mut total: usize = 0;
    let limit = max_chars.saturating_mul(2);
    let mut pos = 0usize;
    let mut inflated_left = MAX_TOTAL_INFLATED_BYTES;

    while inflated_left > 0 {
        let Some(start_rel) = find_bytes(data, b"stream", pos) else {
            break;
        };
        let mut content_start = start_rel + "stream".len();
        // the Python pattern requires `stream` + newline run
        let after = content_start;
        while content_start < data.len() && matches!(data[content_start], b'\r' | b'\n') {
            content_start += 1;
        }
        if content_start == after {
            pos = start_rel + 6;
            continue;
        }
        let Some(end_rel) = find_bytes(data, b"endstream", content_start) else {
            break;
        };
        let mut content_end = end_rel;
        while content_end > content_start
            && matches!(data[content_end - 1], b'\r' | b'\n')
        {
            content_end -= 1;
        }
        let raw = &data[content_start..content_end];
        pos = end_rel + "endstream".len();

        let take_cap = inflated_left.min(MAX_INFLATED_BYTES);
        let body: Vec<u8> = {
            let decoder = flate2::read::ZlibDecoder::new(raw);
            let mut out = Vec::new();
            // Take caps the inflated prefix; the scan below then
            // works within the per-stream and total budgets.
            match decoder.take(take_cap as u64).read_to_end(&mut out) {
                Ok(_) => out,
                Err(_) => raw[..raw.len().min(take_cap)].to_vec(),
            }
        };
        inflated_left -= body.len().min(inflated_left);

        // Pass 1: `(text) Tj`. An unterminated literal means no
        // unescaped ')' remains in this body, so no later '(' can
        // close either; ending the pass keeps the scan linear.
        let mut i = 0;
        while i < body.len() && total < limit {
            if body[i] == b'(' {
                match parse_literal(&body, i) {
                    Some((inner, next)) => {
                        let mut j = next;
                        while j < body.len()
                            && matches!(body[j], b' ' | b'\t' | b'\r' | b'\n')
                        {
                            j += 1;
                        }
                        if body[j..].starts_with(b"Tj") {
                            let text = String::from_utf8_lossy(&inner).trim().to_string();
                            if !text.is_empty() {
                                total += text.chars().count();
                                chunks.push(text);
                            }
                        }
                        i = next;
                        continue;
                    }
                    None => break,
                }
            }
            i += 1;
        }

        // Pass 2: `[(a) 10 (b)] TJ`. With no ']' left in the body
        // no later '[' can close either, so the pass ends there.
        let mut i = 0;
        while i < body.len() && total < limit {
            if body[i] == b'[' {
                let Some(close_rel) = find_bytes(&body, b"]", i + 1) else {
                    break;
                };
                let mut j = close_rel + 1;
                while j < body.len() && matches!(body[j], b' ' | b'\t' | b'\r' | b'\n') {
                    j += 1;
                }
                if body[j..].starts_with(b"TJ") {
                    let array = &body[i + 1..close_rel];
                    let mut k = 0;
                    while k < array.len() && total < limit {
                        if array[k] == b'(' {
                            match parse_literal(array, k) {
                                Some((inner, next)) => {
                                    let text =
                                        String::from_utf8_lossy(&inner).trim().to_string();
                                    if !text.is_empty() {
                                        total += text.chars().count();
                                        chunks.push(text);
                                    }
                                    k = next;
                                    continue;
                                }
                                None => break,
                            }
                        }
                        k += 1;
                    }
                }
                i = close_rel + 1;
                continue;
            }
            i += 1;
        }

        if total >= limit {
            break;
        }
    }
    collapse_ws(&chunks.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn compressed_pdf(content: &[u8], title: Option<&str>) -> Vec<u8> {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(content).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        if let Some(title) = title {
            pdf.extend_from_slice(format!("/Title ({title})\n").as_bytes());
        }
        pdf.extend_from_slice(b"stream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\n");
        pdf
    }

    #[test]
    fn reads_tj_and_tj_array_text() {
        let body = "(جزوه ریاضی) Tj [(فصل) 10 (۳)] TJ";
        let pdf = compressed_pdf(body.as_bytes(), None);
        let text = stream_text(&pdf, 4000);
        assert!(text.contains("جزوه ریاضی"), "got: {text}");
        assert!(text.contains("فصل"), "got: {text}");
    }

    #[test]
    fn inflated_stream_is_capped() {
        // Highly compressible filler past the cap: text before the
        // cap is found, text after it never reaches the scan.
        let mut content = Vec::new();
        content.extend_from_slice(b"(early) Tj ");
        content.extend(std::iter::repeat(b'a').take(MAX_INFLATED_BYTES + 4096));
        content.extend_from_slice(b" (late) Tj");
        let pdf = compressed_pdf(&content, None);
        let text = stream_text(&pdf, 4000);
        assert!(text.contains("early"), "got: {text}");
        assert!(!text.contains("late"), "picked up text past the cap: {text}");
    }

    #[test]
    fn reads_literal_title() {
        let pdf = compressed_pdf(b"(hello) Tj", Some("جزوه ریاضی"));
        assert_eq!(pdf_title(&pdf), "جزوه ریاضی");
    }

    #[test]
    fn uncompressed_streams_still_scan() {
        let mut pdf = Vec::new();
        pdf.extend_from_slice("%PDF-1.4\nstream\n(متن ساده) Tj\nendstream\n".as_bytes());
        let text = stream_text(&pdf, 4000);
        assert!(text.contains("متن ساده"), "got: {text}");
    }

    fn raw_pdf(body: &[u8]) -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\nstream\n");
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendstream\n");
        pdf
    }

    #[test]
    fn many_unterminated_literals_scan_linearly() {
        // No closing paren anywhere: the first parse reaches the
        // end and the pass stops instead of retrying per '('.
        let mut body = vec![b'('; 100_000];
        body.extend_from_slice(b" no terminator");
        let text = stream_text(&raw_pdf(&body), 4000);
        assert_eq!(text, "");
    }

    #[test]
    fn many_unterminated_arrays_scan_linearly() {
        // No ']' anywhere: pass 2 stops at the first '[' scan.
        let mut body = vec![b'['; 100_000];
        body.extend_from_slice(b"(x) Tj");
        let text = stream_text(&raw_pdf(&body), 4000);
        assert!(text.contains("x"), "got: {text}");
    }

    #[test]
    fn unterminated_hex_title_falls_back_to_literal() {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n/Title <FEFF0041 /Title (Real Title)\n");
        assert_eq!(pdf_title(&pdf), "Real Title");
    }

    #[test]
    fn unterminated_literal_title_falls_back_to_hex() {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n/Title ((((never closed /Title <FEFF00480069>\n");
        assert_eq!(pdf_title(&pdf), "Hi");
    }

    #[test]
    fn total_inflated_budget_spans_streams() {
        // Each filler stream inflates to the per-stream cap; the
        // document budget is spent on the first of them, so text
        // in a later stream is never reached.
        let filler = vec![b'a'; MAX_INFLATED_BYTES];
        let contents: Vec<Vec<u8>> = vec![
            b"(early) Tj".to_vec(),
            filler.clone(),
            filler.clone(),
            b"(late) Tj".to_vec(),
        ];
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        for content in &contents {
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(content).unwrap();
            let compressed = encoder.finish().unwrap();
            pdf.extend_from_slice(b"stream\n");
            pdf.extend_from_slice(&compressed);
            pdf.extend_from_slice(b"\nendstream\n");
        }
        let text = stream_text(&pdf, 4000);
        assert!(text.contains("early"), "got: {text}");
        assert!(!text.contains("late"), "picked up text past the budget: {text}");
    }
}
