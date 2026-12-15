import { describe, expect, it } from 'vitest';
import { runSequentially } from './sequential-save';

describe('runSequentially', () => {
  it('continues past a failed item and reports each failure', async () => {
    const done: number[] = [];
    const failures = await runSequentially([
      {
        id: 1,
        name: 'a.txt',
        run: async () => {
          done.push(1);
        },
      },
      {
        id: 2,
        name: 'b.txt',
        run: async () => {
          throw new Error('disk full');
        },
      },
      {
        id: 3,
        name: 'c.txt',
        run: async () => {
          done.push(3);
        },
      },
      {
        id: 4,
        name: 'd.txt',
        run: async () => {
          throw 'plain failure';
        },
      },
    ]);
    expect(done).toEqual([1, 3]);
    expect(failures).toEqual([
      { id: 2, name: 'b.txt', message: 'disk full' },
      { id: 4, name: 'd.txt', message: 'plain failure' },
    ]);
  });

  it('returns no failures when every item saves', async () => {
    const failures = await runSequentially([
      { id: 1, name: 'a.txt', run: async () => undefined },
    ]);
    expect(failures).toEqual([]);
  });
});
