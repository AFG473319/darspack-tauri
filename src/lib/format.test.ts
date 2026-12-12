// School-year labelling against the Persian calendar (Mehr boundary).
import { describe, expect, it } from 'vitest';
import { currentSchoolYear } from './format';

describe('currentSchoolYear', () => {
  it('labels Mehr onward with the new year pair', () => {
    // 15 October 2026 falls in Mehr/Aban 1405.
    expect(currentSchoolYear(new Date(2026, 9, 15))).toBe('1405-1406');
  });

  it('labels before Mehr with the previous pair', () => {
    // 15 June 2026 falls in Khordad 1405.
    expect(currentSchoolYear(new Date(2026, 5, 15))).toBe('1404-1405');
  });
});
