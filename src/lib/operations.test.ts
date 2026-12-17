import { describe, expect, it } from 'vitest';
import { anyModalOpen, loadBlockForView, tryRefresh, type ModalOpenState } from './operations';
import { reviewItemsFromList } from './import-report';
import { unappliedIds } from './sequential-save';

function modalState(patch: Partial<ModalOpenState> = {}): ModalOpenState {
  return {
    bulkOpen: false,
    packageOpen: false,
    verifyOpen: false,
    shareOpen: false,
    reviewOpen: false,
    helpOpen: false,
    feedbackOpen: false,
    ...patch,
  };
}

describe('loadBlockForView', () => {
  it('never blocks the settings view, failed or still loading', () => {
    expect(loadBlockForView('settings', false, true)).toBeNull();
    expect(loadBlockForView('settings', true, false)).toBeNull();
    expect(loadBlockForView('settings', false, false)).toBeNull();
  });

  it('blocks other views with the error first, then the loading state', () => {
    expect(loadBlockForView('library', false, true)).toBe('error');
    expect(loadBlockForView('library', true, true)).toBe('error');
    expect(loadBlockForView('library', true, false)).toBe('loading');
    expect(loadBlockForView('library', false, false)).toBeNull();
    expect(loadBlockForView('trash', true, false)).toBe('loading');
  });
});

describe('anyModalOpen', () => {
  it('is false when every dialog flag is off', () => {
    expect(anyModalOpen(modalState())).toBe(false);
  });

  it('is true for each single open dialog', () => {
    expect(anyModalOpen(modalState({ bulkOpen: true }))).toBe(true);
    expect(anyModalOpen(modalState({ packageOpen: true }))).toBe(true);
    expect(anyModalOpen(modalState({ verifyOpen: true }))).toBe(true);
    expect(anyModalOpen(modalState({ shareOpen: true }))).toBe(true);
    expect(anyModalOpen(modalState({ reviewOpen: true }))).toBe(true);
    expect(anyModalOpen(modalState({ helpOpen: true }))).toBe(true);
    expect(anyModalOpen(modalState({ feedbackOpen: true }))).toBe(true);
  });
});

describe('tryRefresh', () => {
  it('returns the refreshed value on success', async () => {
    await expect(tryRefresh(async () => [1, 2])).resolves.toEqual({ ok: true, value: [1, 2] });
  });

  it('reports a rejection as a message instead of throwing', async () => {
    const result = await tryRefresh(async () => {
      throw new Error('catalog locked');
    });
    expect(result).toEqual({ ok: false, message: 'catalog locked' });
  });

  it('leaves the failed list exact and the retry set failed-only', async () => {
    // A batch whose saves partly failed, followed by a refresh that
    // rejects: the caller still acts on the save outcome alone.
    const failures = [{ id: 2, name: 'b.txt', message: 'locked' }];
    const refreshed = await tryRefresh(async () => {
      throw new Error('refresh failed');
    });
    expect(refreshed.ok).toBe(false);
    expect(failures).toEqual([{ id: 2, name: 'b.txt', message: 'locked' }]);
    expect(unappliedIds([1, 2, 3], failures)).toEqual([2]);
  });

  it('still yields a review from the report when the refresh rejects', async () => {
    const refreshed = await tryRefresh(async () => {
      throw new Error('refresh failed');
    });
    const report = {
      imported: [
        { fileId: 5, subject: null, chapter: null, lesson: null, kind: null, tags: [], subjectConfidence: null, source: null },
      ],
      skipped: [{ name: 'dup.txt', duplicateOf: 'orig.txt' }],
      failed: ['broken.txt'],
      skippedPaths: [],
    };
    const list = refreshed.ok ? refreshed.value : [];
    const { items, missingCount } = reviewItemsFromList(list, report);
    expect(items).toEqual([]);
    expect(missingCount).toBe(1);
    expect(report.skipped).toHaveLength(1);
    expect(report.failed).toEqual(['broken.txt']);
  });
});
