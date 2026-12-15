// Partial-failure summaries for batch operations: a toast names how
// many items failed and shows the first failure in full, which is
// enough to act on without listing every item.

import { formatCount } from './format';
import type { BatchFailure } from './types';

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
