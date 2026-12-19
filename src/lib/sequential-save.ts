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

/**
 * Apply one bulk patch to many files from a single catalog snapshot
 * taken at apply time. Each payload merges the patch into the
 * snapshot record, so fields the patch does not touch keep the
 * values current when the batch starts. An id missing from the
 * snapshot fails on its own (`#id`); a failed snapshot load fails
 * every id with the load error, so a retry resends the whole batch.
 */
export async function applyBulkPatch(
  ids: readonly number[],
  patch: BulkMetaPatch,
  loadFiles: () => Promise<LibraryFile[]>,
  saveMeta: (payload: UpdateFileMetaPayload) => Promise<unknown>,
  nameOf?: (id: number) => string,
): Promise<SaveFailure[]> {
  if (ids.length === 0) return [];
  const nameFor = (id: number): string => nameOf?.(id) ?? `#${id}`;
  let snapshot: Map<number, LibraryFile>;
  try {
    const fresh = await loadFiles();
    snapshot = new Map(fresh.map((f) => [f.id, f] as const));
  } catch (e) {
    return ids.map((id) => ({ id, name: nameFor(id), message: errorMessage(e) }));
  }
  return runSequentially(
    ids.map((id) => {
      const current = snapshot.get(id);
      return {
        id,
        name: current?.originalName ?? nameFor(id),
        run: async () => {
          if (!current) throw new Error(`#${id}`);
          await saveMeta(bulkMetaPayload(current, patch));
        },
      };
    }),
  );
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
