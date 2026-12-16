import { describe, expect, it } from 'vitest';
import { optionLabelForValue } from './dropdown';

const OPTIONS = [
  { value: 'all', label: 'All files' },
  { value: '2', label: 'Science (3)' },
];

describe('optionLabelForValue', () => {
  it('shows the label of the selected option', () => {
    expect(optionLabelForValue(OPTIONS, '2')).toBe('Science (3)');
    expect(optionLabelForValue(OPTIONS, 'all')).toBe('All files');
  });

  it('shows the raw value instead of the first option when nothing matches', () => {
    expect(optionLabelForValue(OPTIONS, '9')).toBe('9');
  });
});
