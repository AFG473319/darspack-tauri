import { describe, expect, it } from 'vitest';
import { duplicateSelectionIds } from './selection';

describe('duplicateSelectionIds', () => {
  it('keeps one copy in each identical-content group unselected', () => {
    const files = [
      { id: 9, sha256: 'same' },
      { id: 2, sha256: 'same' },
      { id: 5, sha256: 'same' },
      { id: 3, sha256: 'other' },
      { id: 7, sha256: 'other' },
      { id: 4, sha256: 'single' },
    ];
    expect(duplicateSelectionIds(files)).toEqual([9, 5, 7]);
  });

  it('selects nothing when every file is unique', () => {
    const files = [
      { id: 1, sha256: 'a' },
      { id: 2, sha256: 'b' },
    ];
    expect(duplicateSelectionIds(files)).toEqual([]);
  });
});
