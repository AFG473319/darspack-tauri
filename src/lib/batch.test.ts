import { describe, expect, it } from 'vitest';
import { summarizeBatchFailures, summarizeExportMissing } from './batch';

describe('summarizeBatchFailures', () => {
  it('names the failed count and the first failure', () => {
    expect(
      summarizeBatchFailures(
        [{ name: 'a.txt', message: 'disk full' }],
        'Could not be read',
        false,
      ),
    ).toBe('Could not be read: 1 · a.txt: disk full');
  });

  it('formats the count in Persian digits when fa is set', () => {
    expect(
      summarizeBatchFailures(
        [
          { name: 'a.txt', message: 'disk full' },
          { name: 'b.txt', message: 'locked' },
        ],
        'خوانده نشد',
        true,
      ),
    ).toBe('خوانده نشد: ۲ · a.txt: disk full');
  });

  it('reports a zero count without a failure detail', () => {
    expect(summarizeBatchFailures([], 'Could not be read', false)).toBe(
      'Could not be read: 0',
    );
  });
});

describe('summarizeExportMissing', () => {
  it('lists the first missing names', () => {
    expect(
      summarizeExportMissing(['a.txt', 'b.txt'], 2, 'Missing from export', 'more', false),
    ).toBe('Missing from export: 2 · a.txt, b.txt');
  });

  it('bounds the list and counts the rest', () => {
    expect(
      summarizeExportMissing(['a', 'b', 'c', 'd', 'e'], 5, 'Missing', 'more', false),
    ).toBe('Missing: 5 · a, b, c (+2 more)');
  });

  it('falls back to the count when no names were sent', () => {
    expect(summarizeExportMissing([], 4, 'Missing', 'more', false)).toBe('Missing: 4');
  });
});
