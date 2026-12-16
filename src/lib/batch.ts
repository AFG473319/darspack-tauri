// Partial-failure summaries for batch operations: a toast names how
// many items failed and shows the first failure in full, which is
// enough to act on without listing every item.

import { formatCount } from './format';
import type { BatchFailure } from './types';

const EXPORT_MISSING_SHOWN = 3;

/**
 * Bounded missing-files summary for an export report: the title, the
 * missing count, the first few names, and the remaining count when
 * the list was cut.
 */
export function summarizeExportMissing(
  missing: readonly string[],
  missingCount: number,
  title: string,
  moreLabel: string,
  fa: boolean,
): string {
  const shown = missing.slice(0, EXPORT_MISSING_SHOWN);
  const rest = missingCount - shown.length;
  const names = shown.join(fa ? '، ' : ', ');
  const more = rest > 0 ? ` (+${formatCount(rest, fa)} ${moreLabel})` : '';
  return names
    ? `${title}: ${formatCount(missingCount, fa)} · ${names}${more}`
    : `${title}: ${formatCount(missingCount, fa)}`;
}

/** One-line summary of a non-empty failure list for an error toast. */
export function summarizeBatchFailures(
  failed: readonly BatchFailure[],
  failedTitle: string,
  fa: boolean,
): string {
  const first = failed[0];
  const detail = first ? ` · ${first.name}: ${first.message}` : '';
  return `${failedTitle}: ${formatCount(failed.length, fa)}${detail}`;
}
