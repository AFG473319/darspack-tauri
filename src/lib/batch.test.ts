import { describe, expect, it } from 'vitest';
import { summarizeBatchFailures } from './batch';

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
