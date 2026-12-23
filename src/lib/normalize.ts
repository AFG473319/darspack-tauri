// Persian text normalization (نرمال‌سازی متن فارسی) — frontend port.
//
// Same match-key rules as the Python app and darspack-mobile: Arabic
// ي/ك become Persian ی/ک, Arabic/Persian digits become Latin, diacritics
// and tatweel are removed, ZWNJ becomes a space, whitespace collapses.
// Display text is never altered — these keys only drive matching, so
// typing style never changes what a search finds.
//
// Implemented as an explicit per-character pass over code points: the
// characters involved (combining marks, ZWNJ) are invisible in source
// when written literally, and digit/letter ranges are clearer as numbers.

const CP = {
  AR_YEH: 0x064a, // ي
  FA_YEH: 0x06cc, // ی
  AR_KAF: 0x0643, // ك
  FA_KAF: 0x06a9, // ک
  TEH_MARBUTA: 0x0629, // ة
  KEH_YEH: 0x06c0, // ۀ
  HEH: 0x0647, // ه
  ZWNJ: 0x200c, // نیم‌فاصله
  TATWEEL: 0x0640, // کشیده
  SUPERSCRIPT_ALEF: 0x0670,
  DIACRITIC_MIN: 0x064b,
  DIACRITIC_MAX: 0x065f,
  ARABIC_INDIC_MIN: 0x0660, // ٠
  EXT_ARABIC_INDIC_MIN: 0x06f0, // ۰
} as const;

function isDiacritic(cp: number): boolean {
  return (
    (cp >= CP.DIACRITIC_MIN && cp <= CP.DIACRITIC_MAX) ||
    cp === CP.SUPERSCRIPT_ALEF ||
    cp === CP.TATWEEL
  );
}

/** Convert Persian/Arabic digits to Latin digits. */
export function latinDigits(text: string | null | undefined): string {
  if (!text) return '';
  let out = '';
  for (const ch of String(text)) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp >= CP.EXT_ARABIC_INDIC_MIN && cp <= CP.EXT_ARABIC_INDIC_MIN + 9) {
      out += String(cp - CP.EXT_ARABIC_INDIC_MIN);
    } else if (
      cp >= CP.ARABIC_INDIC_MIN &&
      cp <= CP.ARABIC_INDIC_MIN + 9
    ) {
      out += String(cp - CP.ARABIC_INDIC_MIN);
    } else {
      out += ch;
    }
  }
  return out;
}

/** Convert Latin digits to Persian digits (for UI display). */
export function persianDigits(text: string | number | null | undefined): string {
  if (text == null) return '';
  let out = '';
  for (const ch of String(text)) {
    if (ch >= '0' && ch <= '9') {
      out += String.fromCodePoint(
        CP.EXT_ARABIC_INDIC_MIN + (ch.charCodeAt(0) - 0x30),
      );
    } else {
      out += ch;
    }
  }
  return out;
}

/** Canonical form for matching keys (keeps case). */
export function normalize(text: string | null | undefined): string {
  if (!text) return '';
  let out = '';
  for (const ch of String(text).normalize('NFC')) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp === CP.AR_YEH) out += String.fromCodePoint(CP.FA_YEH);
    else if (cp === CP.AR_KAF) out += String.fromCodePoint(CP.FA_KAF);
    else if (cp === CP.TEH_MARBUTA || cp === CP.KEH_YEH)
      out += String.fromCodePoint(CP.HEH);
    else if (cp === CP.ZWNJ) out += ' ';
    else if (isDiacritic(cp)) {
      // dropped
    } else if (
      (cp >= 0x0000 && cp <= 0x0008) ||
      (cp >= 0x000e && cp <= 0x001f) ||
      (cp >= 0x007f && cp <= 0x009f) ||
      cp === 0x061c ||
      cp === 0x200e ||
      cp === 0x200f ||
      cp === 0xfeff ||
      (cp >= 0x202a && cp <= 0x202f) ||
      (cp >= 0x2066 && cp <= 0x2069)
    ) {
      // Control and bidi marks never belong in a match key.
    } else if (
      cp >= CP.EXT_ARABIC_INDIC_MIN &&
      cp <= CP.EXT_ARABIC_INDIC_MIN + 9
    ) {
      out += String(cp - CP.EXT_ARABIC_INDIC_MIN);
    } else if (
      cp >= CP.ARABIC_INDIC_MIN &&
      cp <= CP.ARABIC_INDIC_MIN + 9
    ) {
      out += String(cp - CP.ARABIC_INDIC_MIN);
    } else {
      out += ch;
    }
  }
  return out.replace(/\s+/g, ' ').trim();
}

/** normalize + lowercase — the key for names, tags, subjects, queries. */
export function matchKey(text: string | null | undefined): string {
  return normalize(text).toLowerCase();
}
