import { describe, expect, it } from 'vitest';
import { anyModalOpen, loadBlockForView, tryRefresh, type ModalOpenState } from './operations';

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
});
