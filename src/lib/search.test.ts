// Filtering keys mirror the phone-side search clause per token.
import { describe, expect, it } from 'vitest';
import {
  buildSearchIndex,
  fileMatchesSearch,
  filterPreparedFiles,
  prepareFileSearch,
  tokenizeSearchQuery,
} from './search';
import type { LibraryFile } from './types';

function makeFile(patch: Partial<LibraryFile> = {}): LibraryFile {
  return {
    id: 1,
    originalName: 'خلاصه.txt',
    storedName: '000001.txt',
    sizeBytes: 10,
    sha256: 'a'.repeat(64),
    importedAt: '2026-09-23T08:30:00',
    subjectId: 2,
    subjectName: 'علوم تجربی',
    chapter: 5,
    lesson: 3,
    schoolYear: '1405-1406',
    kind: 'جزوه',
    note: '',
    tags: [],
    available: true,
    issue: { duplicateIds: [], conflictIds: [], sameContentDifferentName: false },
    ...patch,
  };
}

describe('tokenizeSearchQuery', () => {
  it('keeps a chapter phrase with a word number as one token', () => {
    const tokens = tokenizeSearchQuery('درس سه');
    expect(tokens).toEqual([{ text: 'درس سه', num: 3, field: 'lesson' }]);
  });

  it('keeps a chapter phrase with Persian digits as one token', () => {
    const tokens = tokenizeSearchQuery('فصل ۵');
    expect(tokens).toEqual([{ text: 'فصل 5', num: 5, field: 'chapter' }]);
  });

  it('leaves a bare word number as a plain token', () => {
    expect(tokenizeSearchQuery('پنج')).toEqual([
      { text: 'پنج', num: null, field: null },
    ]);
  });
});

describe('fileMatchesSearch', () => {
  it('finds a structured chapter from a digit phrase', () => {
    expect(fileMatchesSearch(makeFile(), 'فصل 5')).toBe(true);
    expect(fileMatchesSearch(makeFile(), 'فصل ۵')).toBe(true);
    expect(fileMatchesSearch(makeFile(), 'فصل 4')).toBe(false);
  });

  it('finds a structured chapter from a word-number phrase', () => {
    expect(fileMatchesSearch(makeFile(), 'فصل پنج')).toBe(true);
  });

  it('finds a structured lesson from a word-number phrase', () => {
    expect(fileMatchesSearch(makeFile(), 'درس سه')).toBe(true);
    expect(fileMatchesSearch(makeFile(), 'درس 3')).toBe(true);
  });

  it('does not find a chapter from a bare number query', () => {
    expect(fileMatchesSearch(makeFile(), '5')).toBe(false);
  });

  it('does not find a file from its school year alone', () => {
    expect(fileMatchesSearch(makeFile(), '1405')).toBe(false);
    expect(fileMatchesSearch(makeFile(), '1405-1406')).toBe(false);
  });

  it('still finds name, subject, kind, note, and tag text', () => {
    const file = makeFile({ note: 'مرور قبل آزمون', tags: ['جمع‌بندی'] });
    expect(fileMatchesSearch(file, 'خلاصه')).toBe(true);
    expect(fileMatchesSearch(file, 'علوم')).toBe(true);
    expect(fileMatchesSearch(file, 'جزوه')).toBe(true);
    expect(fileMatchesSearch(file, 'مرور')).toBe(true);
    expect(fileMatchesSearch(file, 'جمع بندی')).toBe(true);
    expect(fileMatchesSearch(file, 'ریاضی')).toBe(false);
  });

  it('requires every token to hit some field', () => {
    const file = makeFile({ note: 'مرور قبل آزمون' });
    expect(fileMatchesSearch(file, 'خلاصه مرور')).toBe(true);
    expect(fileMatchesSearch(file, 'خلاصه ریاضی')).toBe(false);
  });

  it('matches Arabic-script typing against keyed name fields', () => {
    const file = makeFile({ originalName: 'ریاضی.txt', subjectName: 'ریاضی' });
    expect(fileMatchesSearch(file, 'رياضي')).toBe(true);
  });
});

describe('prepared search index', () => {
  it('reuses keys computed once instead of re-normalizing per query', () => {
    const file = makeFile();
    const index = buildSearchIndex([file]);
    expect(filterPreparedFiles(index, 'خلاصه')).toEqual([file]);
    expect(filterPreparedFiles(index, 'علوم')).toEqual([file]);
    expect(filterPreparedFiles(index, 'ریاضی')).toEqual([]);
    expect(filterPreparedFiles(index, '')).toEqual([file]);
  });

  it('keeps the keys captured at prepare time until the index is rebuilt', () => {
    const file = makeFile({ originalName: 'خلاصه.txt' });
    const prepared = prepareFileSearch(file);
    file.originalName = 'ریاضی.txt';
    // The prepared keys still describe the old name; a rebuilt index
    // (on list change) is what picks the new name up.
    expect(filterPreparedFiles([prepared], 'خلاصه')).toEqual([file]);
    expect(filterPreparedFiles(buildSearchIndex([file]), 'ریاضی')).toEqual([file]);
    expect(filterPreparedFiles(buildSearchIndex([file]), 'خلاصه')).toEqual([]);
  });
});
