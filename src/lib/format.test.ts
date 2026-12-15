// School-year labelling against the Persian calendar (Mehr boundary).
import { describe, expect, it } from 'vitest';
import { currentSchoolYear, schoolYearLabel } from './format';

describe('schoolYearLabel', () => {
  it('labels month 1 with the pair that started the previous Mehr', () => {
    expect(schoolYearLabel(1405, 1)).toBe('1404-1405');
  });

  it('labels month 6 with the pair that started the previous Mehr', () => {
    expect(schoolYearLabel(1405, 6)).toBe('1404-1405');
  });

  it('labels month 7 with a new pair starting in that year', () => {
    expect(schoolYearLabel(1405, 7)).toBe('1405-1406');
  });

  it('labels month 12 with the pair that started in month 7', () => {
    expect(schoolYearLabel(1405, 12)).toBe('1405-1406');
  });
});

describe('currentSchoolYear', () => {
  it('labels Mehr onward with the new year pair', () => {
    // 15 October 2026 falls in Mehr/Aban 1405.
    expect(currentSchoolYear(new Date(2026, 9, 15))).toBe('1405-1406');
  });

  it('labels before Mehr with the previous pair', () => {
    // 15 June 2026 falls in Khordad 1405.
    expect(currentSchoolYear(new Date(2026, 5, 15))).toBe('1404-1405');
  });

  it('labels a Farvardin date with the previous pair', () => {
    // 10 April 2026 falls in Farvardin 1405 (month 1).
    expect(currentSchoolYear(new Date(2026, 3, 10))).toBe('1404-1405');
  });

  it('labels a Shahrivar date with the previous pair', () => {
    // 12 September 2026 falls in Shahrivar 1405 (month 6).
    expect(currentSchoolYear(new Date(2026, 8, 12))).toBe('1404-1405');
  });

  it('labels an Esfand date with the pair from its Mehr', () => {
    // 10 March 2027 falls in Esfand 1405 (month 12).
    expect(currentSchoolYear(new Date(2027, 2, 10))).toBe('1405-1406');
  });
});
