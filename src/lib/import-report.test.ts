import { describe, expect, it } from 'vitest';
import {
  importReportIsEmpty,
  normalizeImportReport,
  skippedPathsOf,
} from './import-report';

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
