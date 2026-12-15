// Sequential per-file saves: run every task in order, collect the
// failures with the file name and error text, and keep going past a
// failed item so the remaining items still save.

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
