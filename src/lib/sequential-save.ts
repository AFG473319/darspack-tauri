// Sequential per-file saves: run every task in order, collect the
// failures with the file name and error text, and keep going past a
// failed item so the remaining items still save.
import type { FileKind, LibraryFile, UpdateFileMetaPayload } from './types';

export type SaveFailure = {
  id: number;
  name: string;
  message: string;
};

export type SaveTask = {
  id: number;
  name: string;
  run: () => Promise<unknown>;
};

export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** Fields a bulk edit may set; an absent field keeps the file's value. */
export type BulkMetaPatch = {
  subjectName?: string;
  chapter?: number | null;
  lesson?: number | null;
  kind?: FileKind;
  schoolYear?: string | null;
  tags?: string[];
};

/**
 * Full-replace payload for one file under a bulk patch. Only fields
 * present in the patch take the patch value; every other field comes
 * from the given current record, so the caller passes the freshest
 * known record per file instead of the record from when a dialog
 * opened.
 */
export function bulkMetaPayload(
  current: LibraryFile,
  patch: BulkMetaPatch,
): UpdateFileMetaPayload {
  return {
    fileId: current.id,
    subjectName:
      patch.subjectName !== undefined ? patch.subjectName : (current.subjectName ?? ''),
    chapter: patch.chapter !== undefined ? patch.chapter : current.chapter,
    lesson: patch.lesson !== undefined ? patch.lesson : current.lesson,
    kind: patch.kind !== undefined ? patch.kind : current.kind,
    schoolYear:
      patch.schoolYear !== undefined ? patch.schoolYear : current.schoolYear,
    note: current.note,
    tags: [...(patch.tags !== undefined ? patch.tags : current.tags)],
  };
}

/** Ids from `ids` that no successful save covered (the failed ones). */
export function unappliedIds(
  ids: readonly number[],
  failures: readonly SaveFailure[],
): number[] {
  const failed = new Set(failures.map((failure) => failure.id));
  return ids.filter((id) => failed.has(id));
}

export async function runSequentially(tasks: readonly SaveTask[]): Promise<SaveFailure[]> {
  const failures: SaveFailure[] = [];
  for (const task of tasks) {
    try {
      await task.run();
    } catch (e) {
      failures.push({ id: task.id, name: task.name, message: errorMessage(e) });
    }
  }
  return failures;
}
