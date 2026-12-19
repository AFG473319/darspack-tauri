// Duplicate selection helpers: one copy in each identical-content
// group stays unselected (the lowest id, i.e. the earliest entry).
import type { LibraryFile } from './types';

export function duplicateSelectionIds(
  files: readonly Pick<LibraryFile, 'id' | 'sha256'>[],
): number[] {
  const groups = new Map<string, number[]>();
  for (const file of files) {
    if (!file.sha256) continue;
    const group = groups.get(file.sha256) ?? [];
    group.push(file.id);
    groups.set(file.sha256, group);
  }
  const keepOne = new Set<number>();
  for (const group of groups.values()) {
    if (group.length > 1) keepOne.add(Math.min(...group));
  }
  return files
    .filter((f) => f.sha256 && (groups.get(f.sha256)?.length ?? 0) > 1 && !keepOne.has(f.id))
    .map((f) => f.id);
}

/** Checked names still present in the current list. */
export function checkedPresent(
  checked: Iterable<string>,
  present: Iterable<string>,
): string[] {
  const shown = new Set(present);
  return [...checked].filter((name) => shown.has(name));
}

export function checkedNotShownCount(
  checked: Iterable<number>,
  shown: Iterable<number>,
): number {
  const shownSet = new Set(shown);
  let count = 0;
  for (const id of checked) {
    if (!shownSet.has(id)) count += 1;
  }
  return count;
}

/**
 * Checked names left after a batch: only the ones that failed, so a
 * retry sends just those. No failures clears the selection.
 */
export function checkedAfterBatch(
  checked: Iterable<string>,
  failedNames: Iterable<string>,
): string[] {
  const failed = new Set(failedNames);
  return [...checked].filter((name) => failed.has(name));
}
