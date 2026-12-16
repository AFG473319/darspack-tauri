// Desktop filtering with the same keys as the phone-side search
// (src-tauri core search): each token must hit the file name key, the
// subject key, a tag key, the raw note, or the raw kind. A Persian
// chapter/lesson phrase («فصل N» / «درس N», digits or word numbers)
// also hits the matching structured column. The school-year value and
// synthetic chapter/lesson labels are not search text.
import { matchKey } from './normalize';
import type { LibraryFile } from './types';

export type SearchToken = {
  text: string;
  num: number | null;
  field: 'chapter' | 'lesson' | null;
};

const MAX_TOKENS = 8;
const MAX_TOKEN_LEN = 64;

// Word numbers in longest-first order so a longer word wins over a
// shorter prefix of the same word.
const PHRASE_WORDS: [string, number][] = [
  ['دوازده', 12],
  ['یازده', 11],
  ['ده', 10],
  ['نه', 9],
  ['هشت', 8],
  ['هفت', 7],
  ['شش', 6],
  ['پنج', 5],
  ['چهار', 4],
  ['سه', 3],
  ['دو', 2],
  ['یک', 1],
];

function isArabicScript(ch: string): boolean {
  const cp = ch.codePointAt(0) ?? 0;
  return cp >= 0x0600 && cp <= 0x06ff;
}

function truncateToken(text: string): string {
  return Array.from(text).slice(0, MAX_TOKEN_LEN).join('');
}

// ASCII-only fold, matching the phone-side LIKE behaviour for the two
// raw fields: ASCII letters compare case-insensitively, other letters
// compare exactly as stored.
function asciiFold(text: string): string {
  return text.replace(/[A-Z]/g, (c) => c.toLowerCase());
}

function parsePhraseNumber(
  key: string,
  idx: number,
  label: string,
): { num: number; consumed: number } | null {
  const rest = key.slice(idx + label.length);
  const trimmed = rest.replace(/^ +/, '');
  const skipped = rest.length - trimmed.length;

  let digitLen = 0;
  while (digitLen < trimmed.length && trimmed[digitLen] >= '0' && trimmed[digitLen] <= '9') {
    digitLen += 1;
  }
  if (digitLen >= 1 && digitLen <= 2) {
    const after = trimmed.at(digitLen);
    if (after === undefined || !isArabicScript(after)) {
      const num = Number(trimmed.slice(0, digitLen));
      if (Number.isFinite(num)) return { num, consumed: skipped + digitLen };
    }
  }
  for (const [word, num] of PHRASE_WORDS) {
    if (trimmed.startsWith(word)) {
      const after = trimmed.at(word.length);
      if (after === undefined || !isArabicScript(after)) {
        return { num, consumed: skipped + word.length };
      }
    }
  }
  return null;
}

export function tokenizeSearchQuery(query: string): SearchToken[] {
  const key = matchKey(query);
  const out: SearchToken[] = [];
  let segStart = 0;
  let scan = 0;

  const addPlain = (text: string): void => {
    for (const word of text.split(/\s+/).filter(Boolean)) {
      out.push({ text: truncateToken(word), num: null, field: null });
    }
  };

  while (scan < key.length) {
    const nextChapter = key.indexOf('فصل', scan);
    const nextLesson = key.indexOf('درس', scan);
    let idx = -1;
    let label = '';
    let field: 'chapter' | 'lesson' = 'chapter';
    if (nextChapter >= 0 && (nextLesson < 0 || nextChapter <= nextLesson)) {
      idx = nextChapter;
      label = 'فصل';
      field = 'chapter';
    } else if (nextLesson >= 0) {
      idx = nextLesson;
      label = 'درس';
      field = 'lesson';
    } else {
      break;
    }
    const parsed = parsePhraseNumber(key, idx, label);
    if (parsed) {
      addPlain(key.slice(segStart, idx));
      const end = idx + label.length + parsed.consumed;
      out.push({
        text: truncateToken(key.slice(idx, end).trim()),
        num: parsed.num,
        field,
      });
      segStart = end;
      scan = end;
    } else {
      scan = idx + label.length;
    }
  }
  addPlain(key.slice(segStart));
  return out.slice(0, MAX_TOKENS);
}

export function fileMatchesSearch(file: LibraryFile, query: string): boolean {
  return fileMatchesTokens(prepareFileSearch(file), tokenizeSearchQuery(query));
}

/** Normalized keys for one file, computed once and reused per keystroke. */
export type PreparedFileSearch = {
  file: LibraryFile;
  keyedFields: string[];
  rawFields: string[];
};

export function prepareFileSearch(file: LibraryFile): PreparedFileSearch {
  return {
    file,
    keyedFields: [
      matchKey(file.originalName),
      matchKey(file.subjectName ?? ''),
      ...(file.tags ?? []).map((tag) => matchKey(tag)),
    ],
    rawFields: [asciiFold(file.note ?? ''), asciiFold(file.kind ?? '')],
  };
}

/** Search index for a file list; rebuild it when the list changes. */
export function buildSearchIndex(
  files: readonly LibraryFile[],
): PreparedFileSearch[] {
  return files.map(prepareFileSearch);
}

export function fileMatchesTokens(
  prepared: PreparedFileSearch,
  tokens: readonly SearchToken[],
): boolean {
  if (tokens.length === 0) return true;
  const { file, keyedFields, rawFields } = prepared;
  return tokens.every((token) => {
    if (keyedFields.some((field) => field.includes(token.text))) return true;
    if (rawFields.some((field) => field.includes(asciiFold(token.text)))) return true;
    if (token.field === 'chapter' && file.chapter === token.num) return true;
    if (token.field === 'lesson' && file.lesson === token.num) return true;
    return false;
  });
}

/** Filter a prepared index; the query is tokenized once for the whole list. */
export function filterPreparedFiles(
  index: readonly PreparedFileSearch[],
  query: string,
): LibraryFile[] {
  const tokens = tokenizeSearchQuery(query);
  if (tokens.length === 0) return index.map((p) => p.file);
  return index
    .filter((prepared) => fileMatchesTokens(prepared, tokens))
    .map((prepared) => prepared.file);
}
