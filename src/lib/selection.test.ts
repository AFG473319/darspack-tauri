import { describe, expect, it } from 'vitest';
import {
  checkedAfterBatch,
  checkedNotShownCount,
  checkedPresent,
  duplicateSelectionIds,
} from './selection';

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

describe('trash selection pruning', () => {
  it('keeps only checked names still present in the list', () => {
    expect(checkedPresent(['a', 'b', 'c'], ['b', 'c', 'd'])).toEqual(['b', 'c']);
  });

  it('keeps only failed names checked after a partial batch', () => {
    expect(checkedAfterBatch(['a', 'b', 'c'], ['b'])).toEqual(['b']);
  });

  it('clears every checked name when nothing failed', () => {
    expect(checkedAfterBatch(['a', 'b'], [])).toEqual([]);
  });
});

describe('checkedNotShownCount', () => {
  it('counts checked ids hidden by filters or pagination', () => {
    expect(checkedNotShownCount([1, 2, 3, 4], [2, 4, 5])).toBe(2);
  });

  it('is zero when every checked row is shown', () => {
    expect(checkedNotShownCount([1, 2], [1, 2, 3])).toBe(0);
  });
});
