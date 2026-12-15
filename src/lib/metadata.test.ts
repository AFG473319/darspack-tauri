import { describe, expect, it } from 'vitest';
import { parsePositiveIntField } from './metadata';

describe('parsePositiveIntField', () => {
  it('treats empty and whitespace-only text as no value', () => {
    expect(parsePositiveIntField('')).toEqual({ ok: true, value: null });
    expect(parsePositiveIntField('   ')).toEqual({ ok: true, value: null });
  });

  it('parses a plain positive integer, trimming surrounding space', () => {
    expect(parsePositiveIntField('3')).toEqual({ ok: true, value: 3 });
    expect(parsePositiveIntField(' 12 ')).toEqual({ ok: true, value: 12 });
  });

  it('converts Persian and Arabic-Indic digits', () => {
    expect(parsePositiveIntField('۳')).toEqual({ ok: true, value: 3 });
    expect(parsePositiveIntField('١٢')).toEqual({ ok: true, value: 12 });
    expect(parsePositiveIntField('۱۲')).toEqual({ ok: true, value: 12 });
  });

  it('rejects zero and negative values', () => {
    expect(parsePositiveIntField('0')).toEqual({ ok: false });
    expect(parsePositiveIntField('-2')).toEqual({ ok: false });
    expect(parsePositiveIntField('+2')).toEqual({ ok: false });
  });

  it('rejects decimals instead of truncating them', () => {
    expect(parsePositiveIntField('1.5')).toEqual({ ok: false });
    expect(parsePositiveIntField('1/2')).toEqual({ ok: false });
  });

  it('rejects trailing or embedded letters and other junk', () => {
    expect(parsePositiveIntField('2abc')).toEqual({ ok: false });
    expect(parsePositiveIntField('a2')).toEqual({ ok: false });
    expect(parsePositiveIntField('1 2')).toEqual({ ok: false });
    expect(parsePositiveIntField('—')).toEqual({ ok: false });
  });

  it('rejects values beyond the safe integer range', () => {
    expect(parsePositiveIntField('9007199254740993')).toEqual({ ok: false });
    expect(parsePositiveIntField('999999999999999999999')).toEqual({ ok: false });
  });
});
