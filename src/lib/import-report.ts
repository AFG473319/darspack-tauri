// Import report normalization: older payloads and the browser-preview
// data may omit fields the core now sends, so every report is shaped
// into the full form before the review dialog reads it.
import type { ImportReport } from './types';

/** String entries of `skippedPaths`, tolerating a missing or mistyped field. */
export function skippedPathsOf(
  report: { skippedPaths?: unknown } | null | undefined,
): string[] {
  const raw = report?.skippedPaths;
  if (!Array.isArray(raw)) return [];
  return raw.filter((p): p is string => typeof p === 'string');
}

/** Full import report with every list present. */
export function normalizeImportReport(
  raw: Partial<ImportReport> | null | undefined,
): ImportReport {
  return {
    imported: raw?.imported ?? [],
    skipped: raw?.skipped ?? [],
    failed: raw?.failed ?? [],
    skippedPaths: skippedPathsOf(raw),
  };
}

/** True when an import produced nothing to review or report. */
export function importReportIsEmpty(report: ImportReport): boolean {
  return (
    report.imported.length === 0 &&
    report.skipped.length === 0 &&
    report.failed.length === 0 &&
    report.skippedPaths.length === 0
  );
}
