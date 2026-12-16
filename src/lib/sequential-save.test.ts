import { describe, expect, it } from 'vitest';
import { bulkMetaPayload, runSequentially, unappliedIds } from './sequential-save';
import type { LibraryFile } from './types';

function makeFile(patch: Partial<LibraryFile> = {}): LibraryFile {
  return {
    id: 7,
    originalName: 'a.txt',
    storedName: '000007.txt',
    sizeBytes: 10,
    sha256: 'a'.repeat(64),
    importedAt: '2026-09-23T08:30:00',
    subjectId: 2,
    subjectName: 'علوم',
    chapter: 3,
    lesson: 4,
    schoolYear: '1404-1405',
    kind: 'جزوه',
    note: 'keep me',
    tags: ['old'],
    available: true,
    issue: { duplicateIds: [], conflictIds: [], sameContentDifferentName: false },
    ...patch,
  };
}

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

describe('bulkMetaPayload', () => {
  it('applies only the patched fields and keeps the rest from the current record', () => {
    const payload = bulkMetaPayload(makeFile(), { chapter: 9 });
    expect(payload).toEqual({
      fileId: 7,
      subjectName: 'علوم',
      chapter: 9,
      lesson: 4,
      kind: 'جزوه',
      schoolYear: '1404-1405',
      note: 'keep me',
      tags: ['old'],
    });
  });

  it('merges against a fresh record rather than an older snapshot', () => {
    const fresh = makeFile({ note: 'edited elsewhere', tags: ['new'], subjectName: 'ریاضی' });
    const payload = bulkMetaPayload(fresh, { subjectName: 'فیزیک' });
    expect(payload.subjectName).toBe('فیزیک');
    expect(payload.note).toBe('edited elsewhere');
    expect(payload.tags).toEqual(['new']);
  });

  it('copies the tag list instead of sharing it', () => {
    const fresh = makeFile();
    const payload = bulkMetaPayload(fresh, {});
    payload.tags.push('x');
    expect(fresh.tags).toEqual(['old']);
  });
});

describe('unappliedIds', () => {
  it('returns only the failed ids, in order, for a retry', () => {
    expect(
      unappliedIds([1, 2, 3, 4], [
        { id: 2, name: 'b.txt', message: 'locked' },
        { id: 4, name: 'd.txt', message: 'locked' },
      ]),
    ).toEqual([2, 4]);
    expect(unappliedIds([1, 2], [])).toEqual([]);
  });
});
