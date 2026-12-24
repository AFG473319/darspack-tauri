//! Persian text normalization (نرمال‌سازی متن فارسی).
//!
//! Port of `core/normalize.py`: builds *match keys* so typing style never
//! changes what matches. Display text is never altered by these helpers.
//!
//! - Arabic ي/ك become Persian ی/ک («رياضي» finds «ریاضی»)
//! - Arabic and Persian digits become Latin («فصل ۳» matches «فصل 3»)
//! - diacritics (اعراب) and tatweel (کشیده) are removed
//! - ZWNJ (نیم‌فاصله, U+200C) is treated as a space, so «نمونه‌سوال»
//!   matches «نمونه سوال»
//! - whitespace collapses to single spaces
//!
//! Written as an explicit per-character pass over code points: the
//! characters involved are invisible in source when written literally.
//! (NFC composition is not done — Rust std has no Unicode normalization;
//! Persian text in practice arrives composed, and the Python app's keys
//! remain valid match targets either way.)

/// Canonical form used for matching keys (see module docstring).
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let cp = ch as u32;
        match cp {
            0x064A => out.push('\u{06CC}'),                           // ي → ی
            0x0643 => out.push('\u{06A9}'),                           // ك → ک
            0x0629 | 0x06C0 => out.push('\u{0647}'),                  // ة / ۀ → ه
            0x200C => out.push(' '), // ZWNJ → space (matching only)
            0x0640 | 0x0670 => {}    // tatweel, superscript alef: drop
            0x064B..=0x065F => {}    // diacritics: drop
            0x0000..=0x0008 | 0x000E..=0x001F | 0x007F..=0x009F => {} // controls: drop
            0x061C | 0x200E | 0x200F | 0xFEFF => {} // directional marks, BOM: drop
            0x202A..=0x202F | 0x2066..=0x2069 => {} // bidi controls: drop
            0x06F0..=0x06F9 => out.push(char::from_digit(cp - 0x06F0, 10).unwrap()),
            0x0660..=0x0669 => out.push(char::from_digit(cp - 0x0660, 10).unwrap()),
            _ => out.push(ch),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `normalize` + lowercase — the key for names, tags, subjects, queries.
pub fn match_key(text: &str) -> String {
    normalize(text).to_lowercase()
}

/// Drop C0/C1 controls and bidi controls from stored display text.
/// Tabs and newlines are kept only when `allow_newline` is set (notes).
pub fn strip_controls(text: &str, allow_newline: bool) -> String {
    text.chars()
        .filter(|ch| {
            let cp = *ch as u32;
            if matches!(cp, 0x061C | 0x200E | 0x200F | 0xFEFF)
                || (0x202A..=0x202F).contains(&cp)
                || (0x2066..=0x2069).contains(&cp)
            {
                return false;
            }
            if cp < 0x20 {
                return allow_newline && matches!(cp, 0x09 | 0x0A | 0x0D);
            }
            !(0x7F..=0x9F).contains(&cp)
        })
        .collect()
}

/// Convert Persian/Arabic digits to Latin digits (display stays untouched).
pub fn latin_digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let cp = ch as u32;
        if (0x06F0..=0x06F9).contains(&cp) {
            out.push(char::from_digit(cp - 0x06F0, 10).unwrap());
        } else if (0x0660..=0x0669).contains(&cp) {
            out.push(char::from_digit(cp - 0x0660, 10).unwrap());
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_letters_become_persian() {
        assert_eq!(match_key("رياضي"), "ریاضی");
        assert_eq!(match_key("كتاب"), "کتاب");
    }

    #[test]
    fn digits_become_latin() {
        assert_eq!(match_key("فصل ۳"), "فصل 3");
        assert_eq!(match_key("فصل ٣"), "فصل 3"); // Arabic-Indic ٣
        assert_eq!(latin_digits("۱۴۰۵-۱۴۰۶"), "1405-1406");
    }

    #[test]
    fn zwnj_becomes_space_for_matching() {
        assert_eq!(match_key("نمونه\u{200C}سوال"), "نمونه سوال");
        assert_eq!(match_key("نمونه سوال"), match_key("نمونه\u{200C}سوال"));
    }

    #[test]
    fn diacritics_and_tatweel_are_removed() {
        // ر + kasra (U+0650) + یاضی
        assert_eq!(match_key("ر\u{0650}یاضی"), "ریاضی");
        // ک + tatweel (U+0640) + تاب
        assert_eq!(match_key("ک\u{0640}تاب"), "کتاب");
    }

    #[test]
    fn control_and_bidi_marks_are_dropped() {
        assert_eq!(match_key("ریاضی\u{202E}\u{200E}"), "ریاضی");
        assert_eq!(match_key("a\0b"), "ab");
        assert_eq!(match_key("a\u{200B}b"), "a\u{200B}b");
    }

    #[test]
    fn whitespace_collapses_and_case_folds() {
        assert_eq!(match_key("  Hello   WORLD  "), "hello world");
        assert_eq!(normalize(""), "");
        assert_eq!(match_key(""), "");
    }
}
