import { describe, expect, it } from 'vitest';
import {
  importReportIsEmpty,
  normalizeImportReport,
  reviewItemsFromList,
  skippedPathsOf,
} from './import-report';
import type { ImportReport, LibraryFile } from './types';

function makeFile(id: number): LibraryFile {
  return {
    id,
    originalName: `file-${id}.txt`,
    storedName: `${String(id).padStart(6, '0')}.txt`,
    sizeBytes: 10,
    sha256: 'a'.repeat(64),
    importedAt: '2026-09-23T08:30:00',
    subjectId: null,
    subjectName: null,
    chapter: null,
    lesson: null,
    schoolYear: null,
    kind: null,
    note: '',
    tags: [],
    available: true,
    issue: { duplicateIds: [], conflictIds: [], sameContentDifferentName: false },
  };
}

const REPORT: ImportReport = {
  imported: [
    { fileId: 1, subject: 'ریاضی', chapter: null, lesson: null, kind: null, tags: [], subjectConfidence: null, source: null },
    { fileId: 2, subject: null, chapter: null, lesson: null, kind: null, tags: [], subjectConfidence: null, source: null },
  ],
  skipped: [{ name: 'dup.txt', duplicateOf: 'orig.txt' }],
  failed: ['broken.txt'],
  skippedPaths: ['linked-folder'],
};

describe('normalizeImportReport', () => {
  it('keeps skippedPaths from the payload', () => {
    const report = normalizeImportReport({
      imported: [],
      skipped: [],
      failed: [],
      skippedPaths: ['C:\\incoming\\linked'],
    });
    expect(report.skippedPaths).toEqual(['C:\\incoming\\linked']);
  });

  it('defaults a missing skippedPaths field to an empty list', () => {
    const report = normalizeImportReport({ imported: [], skipped: [], failed: [] });
    expect(report.skippedPaths).toEqual([]);
    expect(skippedPathsOf(undefined)).toEqual([]);
    expect(skippedPathsOf(null)).toEqual([]);
  });

  it('drops non-string skipped path entries', () => {
    const report = normalizeImportReport({
      skippedPaths: ['a', 7, null, 'b'] as unknown as string[],
    });
    expect(report.skippedPaths).toEqual(['a', 'b']);
  });
});

describe('reviewItemsFromList', () => {
  it('pairs suggestions with refreshed records and counts the absent ones', () => {
    const { items, missingCount } = reviewItemsFromList([makeFile(1)], REPORT);
    expect(items.map((item) => item.file.id)).toEqual([1]);
    expect(items[0]?.suggestion.subject).toBe('ریاضی');
    expect(missingCount).toBe(1);
  });

  it('keeps every imported file missing when the refreshed list is empty', () => {
    const { items, missingCount } = reviewItemsFromList([], REPORT);
    expect(items).toEqual([]);
    expect(missingCount).toBe(2);
    // The report lists pass through untouched for the review dialog.
    expect(REPORT.skipped).toEqual([{ name: 'dup.txt', duplicateOf: 'orig.txt' }]);
    expect(REPORT.failed).toEqual(['broken.txt']);
    expect(REPORT.skippedPaths).toEqual(['linked-folder']);
  });
});

describe('importReportIsEmpty', () => {
  it('is empty only when every list is empty', () => {
    expect(
      importReportIsEmpty({ imported: [], skipped: [], failed: [], skippedPaths: [] }),
    ).toBe(true);
    expect(
      importReportIsEmpty({ imported: [], skipped: [], failed: [], skippedPaths: ['x'] }),
    ).toBe(false);
  });
});
