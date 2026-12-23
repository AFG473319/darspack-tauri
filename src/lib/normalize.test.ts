// Pass-table tests for the match-key rules, mirroring the Python app's
// (and darspack-mobile's) normalization behaviour. Invisible code points
// (ZWNJ, diacritics, tatweel) are built with String.fromCodePoint.
import { describe, expect, it } from 'vitest';
import { latinDigits, matchKey, normalize, persianDigits } from './normalize';

const ZWNJ = String.fromCodePoint(0x200c);
const KASRA = String.fromCodePoint(0x0650);
const TATWEEL = String.fromCodePoint(0x0640);

describe('normalize / matchKey', () => {
  it('maps Arabic ي/ك to Persian ی/ک', () => {
    expect(matchKey('رياضي')).toBe('ریاضی');
    expect(matchKey('كتاب')).toBe('کتاب');
  });

  it('maps Persian and Arabic-Indic digits to Latin', () => {
    expect(matchKey('فصل ۳')).toBe('فصل 3');
    expect(matchKey('فصل ٣')).toBe('فصل 3');
    expect(latinDigits('۱۴۰۵-۱۴۰۶')).toBe('1405-1406');
  });

  it('treats ZWNJ as a space for matching', () => {
    expect(matchKey(`نمونه${ZWNJ}سوال`)).toBe('نمونه سوال');
    expect(matchKey('نمونه سوال')).toBe(matchKey(`نمونه${ZWNJ}سوال`));
  });

  it('removes diacritics and tatweel', () => {
    expect(matchKey(`ر${KASRA}یاضی`)).toBe('ریاضی');
    expect(matchKey(`ک${TATWEEL}تاب`)).toBe('کتاب');
  });

  it('drops control and bidi marks from match keys', () => {
    const RLO = String.fromCodePoint(0x202e);
    const LRM = String.fromCodePoint(0x200e);
    expect(matchKey(`ریاضی${RLO}${LRM}`)).toBe('ریاضی');
    expect(matchKey(`a\u0000b`)).toBe('ab');
  });

  it('collapses whitespace and case-folds in matchKey only', () => {
    expect(matchKey('  Hello   WORLD  ')).toBe('hello world');
    expect(normalize('  Hello   WORLD  ')).toBe('Hello WORLD');
    expect(normalize('')).toBe('');
    expect(matchKey(null)).toBe('');
  });
});

describe('persianDigits', () => {
  it('converts Latin digits for display', () => {
    expect(persianDigits('1405')).toBe('۱۴۰۵');
    expect(persianDigits('a1b2')).toBe('a۱b۲');
    expect(persianDigits(null)).toBe('');
  });
});
