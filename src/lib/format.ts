// Display formatting helpers: sizes, counts, Jalali dates.
//
// Numbers shown to a Persian UI use Persian digits; the stored values
// stay Latin (the catalog is machine data, display is human data).

import { persianDigits } from './normalize';

/** 2400000 → «۲٫۳ MB» style, fa or en per flag. */
export function formatSize(bytes: number | null | undefined, fa = true): string {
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
export function formatCount(n: number, fa = true): string {
  const text = Number(n ?? 0).toLocaleString('en-US');
  return fa ? persianDigits(text) : text;
}

/**
 * ISO datetime → Jalali calendar date («۲۳ شهریور ۱۴۰۵») via the
 * webview's built-in Persian calendar. Falls back to the ISO date
 * prefix when Intl is unavailable.
 */
export function formatDateJalali(iso: string | null | undefined, fa = true): string {
  if (!iso) return fa ? persianDigits('—') : '—';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return String(iso).slice(0, 10);
  try {
    return new Intl.DateTimeFormat(fa ? 'fa-IR' : 'en-GB', {
      calendar: 'persian',
      year: 'numeric',
      month: 'long',
      day: 'numeric',
    }).format(date);
  } catch {
    return String(iso).slice(0, 10);
  }
}

/** Seconds left → «۲۹:۴۱» countdown shown by live indicators (LAN banner). */
export function formatRemaining(totalSeconds: number, fa = true): string {
  const s = Math.max(0, Math.ceil(totalSeconds));
  const mm = String(Math.floor(s / 60)).padStart(2, '0');
  const ss = String(s % 60).padStart(2, '0');
  const text = `${mm}:${ss}`;
  return fa ? persianDigits(text) : text;
}

/** '1405-1406' stored → «۱۴۰۵–۱۴۰۶» displayed (fa) or as-is (en). */
export function formatSchoolYear(year: string | null | undefined, fa = true): string {
  if (!year) return '';
  const text = String(year).replace('-', '–');
  return fa ? persianDigits(text) : text;
}

/** Label for a Jalali year/month pair: months 1-6 close the pair that
 * started the previous Mehr; month 7 onward opens a new pair. */
export function schoolYearLabel(jalaliYear: number, jalaliMonth: number): string {
  return jalaliMonth >= 7
    ? `${jalaliYear}-${jalaliYear + 1}`
    : `${jalaliYear - 1}-${jalaliYear}`;
}

/**
 * The school-year label («1405-1406», Latin digits, Mehr→Shahrivar span)
 * a date belongs to, via the webview's Persian calendar parts. Returns
 * '' if the calendar is unavailable. Mirrors core/schoolyear.rs.
 */
export function currentSchoolYear(at: Date = new Date()): string {
  try {
    const parts = new Intl.DateTimeFormat('en-u-ca-persian', {
      year: 'numeric',
      month: 'numeric',
    }).formatToParts(at);
    const year = Number(parts.find((p) => p.type === 'year')?.value);
    const month = Number(parts.find((p) => p.type === 'month')?.value);
    if (!Number.isFinite(year) || !Number.isFinite(month) || !year || !month) {
      return '';
    }
    return schoolYearLabel(year, month);
  } catch {
    return '';
  }
}
