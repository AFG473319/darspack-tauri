// Import report normalization: older payloads and the browser-preview
// data may omit fields the core now sends, so every report is shaped
// into the full form before the review dialog reads it.
import type { ImportReport, ImportSuggestion, LibraryFile } from './types';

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

/**
 * Pair each imported suggestion with its refreshed catalog record
 * for the review dialog. Suggestions whose file is absent from the
 * list are counted as missing instead of being dropped silently;
 * the skipped and failed lists of the report pass through untouched.
 */
export function reviewItemsFromList(
  list: readonly LibraryFile[],
  report: ImportReport,
): { items: { file: LibraryFile; suggestion: ImportSuggestion }[]; missingCount: number } {
  const byId = new Map(list.map((f) => [f.id, f] as const));
  const items = report.imported.flatMap((suggestion) => {
    const file = byId.get(suggestion.fileId);
    return file ? [{ file, suggestion }] : [];
  });
  return { items, missingCount: report.imported.length - items.length };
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
