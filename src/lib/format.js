// Display formatting helpers: sizes, counts, Jalali dates.
//
// Numbers shown to a Persian UI use Persian digits; the stored values
// stay Latin (the catalog is machine data, display is human data).

import { persianDigits } from './normalize.js';

/** 2400000 → «۲٫۳ MB» style, fa or en per flag. */
export function formatSize(bytes, fa = true) {
  if (bytes == null) return fa ? persianDigits('—') : '—';
  const units = ['B', 'KB', 'MB', 'GB'];
  let value = Number(bytes);
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const shown =
    unit === 0
      ? String(Math.round(value))
      : value >= 10
        ? String(Math.round(value))
        : value.toFixed(1).replace(/\.0$/, '');
  const text = `${shown} ${units[unit]}`;
  return fa ? persianDigits(text) : text;
}

/** Integer with thousands separator, in the UI language's digits. */
export function formatCount(n, fa = true) {
  const text = Number(n ?? 0).toLocaleString('en-US');
  return fa ? persianDigits(text) : text;
}

/**
 * ISO datetime → Jalali calendar date («۲۳ شهریور ۱۴۰۵») via the
 * webview's built-in Persian calendar. Falls back to the ISO date
 * prefix when Intl is unavailable.
 */
export function formatDateJalali(iso, fa = true) {
  if (!iso) return fa ? persianDigits('—') : '—';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return String(iso).slice(0, 10);
  try {
    const formatted = new Intl.DateTimeFormat(fa ? 'fa-IR' : 'en-GB', {
      calendar: 'persian',
      year: 'numeric',
      month: 'long',
      day: 'numeric',
    }).format(date);
    return formatted;
  } catch {
    return String(iso).slice(0, 10);
  }
}

/** '1405-1406' stored → «۱۴۰۵–۱۴۰۶» displayed (fa) or as-is (en). */
export function formatSchoolYear(year, fa = true) {
  if (!year) return '';
  const text = String(year).replace('-', '–');
  return fa ? persianDigits(text) : text;
}
