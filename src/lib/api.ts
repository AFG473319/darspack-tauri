// Frontend ↔ Rust bridge.
//
// In the installed app every call goes to a Tauri command. Outside
// Tauri (plain `vite dev` in a browser) there is no backend, so the same
// functions serve an in-memory sample dataset instead — the UI cannot
// tell the difference, and a visible banner in App.tsx says which mode
// is running. The mock exists for development and screenshots only;
// it never touches a real catalog.

import { invoke } from '@tauri-apps/api/core';
import { matchKey } from './normalize';
import { SAMPLE_FILES, type SampleFile } from './sample';
import type {
  AppInfo,
  LibraryFile,
  LibrarySummary,
  SubjectCount,
  TrashEntry,
  UpdateFileMetaPayload,
} from './types';

export const IS_TAURI: boolean =
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

// --- duplicate/conflict flagging (mirror of Rust core/dedup.rs) ----------

export function computeIssues(files: SampleFile[]): LibraryFile[] {
  const byHash = new Map<string, number[]>();
  const byName = new Map<string, SampleFile[]>();
  for (const f of files) {
    const hashGroup = byHash.get(f.sha256) ?? [];
    hashGroup.push(f.id);
    byHash.set(f.sha256, hashGroup);
    const key = matchKey(f.originalName);
    const nameGroup = byName.get(key) ?? [];
    nameGroup.push(f);
    byName.set(key, nameGroup);
  }
  const nameOf = new Map<number, string>(
    files.map((f) => [f.id, matchKey(f.originalName)]),
  );
  return files.map((f) => {
    const duplicateIds = (byHash.get(f.sha256) ?? []).filter((id) => id !== f.id);
    const sameName = byName.get(matchKey(f.originalName)) ?? [];
    const conflictIds = sameName
      .filter((o) => o.id !== f.id && o.sha256 !== f.sha256)
      .map((o) => o.id);
    const sameContentDifferentName = duplicateIds.some(
      (id) => nameOf.get(id) !== nameOf.get(f.id),
    );
    return {
      ...f,
      issue: { duplicateIds, conflictIds, sameContentDifferentName },
    };
  });
}

function summarize(files: SampleFile[], libraryPath: string): LibrarySummary {
  const subjects = new Map<number, SubjectCount>();
  let unclassified = 0;
  for (const f of files) {
    if (f.subjectId == null) {
      unclassified += 1;
    } else {
      const cur = subjects.get(f.subjectId) ?? {
        id: f.subjectId,
        name: f.subjectName ?? '',
        count: 0,
      };
      cur.count += 1;
      subjects.set(f.subjectId, cur);
    }
  }
  const byHash = new Map<string, SampleFile[]>();
  for (const f of files) {
    const group = byHash.get(f.sha256) ?? [];
    group.push(f);
    byHash.set(f.sha256, group);
  }
  let dupWastedBytes = 0;
  for (const group of byHash.values()) {
    if (group.length > 1) dupWastedBytes += (group.length - 1) * group[0].sizeBytes;
  }
  return {
    libraryPath,
    total: files.length,
    unclassified,
    subjects: [...subjects.values()].sort((a, b) => a.name.localeCompare(b.name)),
    dupWastedBytes,
  };
}

// --- browser-preview mock state -------------------------------------------

let mockFiles: SampleFile[] = [];

function mockSummary(): LibrarySummary {
  return summarize(mockFiles, '(browser preview)');
}

// --- public API (same shapes in both modes) --------------------------------

export async function appInfo(): Promise<AppInfo> {
  if (IS_TAURI) return invoke<AppInfo>('app_info');
  return { version: '0.1.0', libraryPath: '(browser preview)', platform: 'browser' };
}

export async function openLibrary(): Promise<LibrarySummary> {
  if (IS_TAURI) return invoke<LibrarySummary>('open_library');
  return mockSummary();
}

export async function listFiles(): Promise<LibraryFile[]> {
  if (IS_TAURI) return invoke<LibraryFile[]>('list_files');
  return computeIssues(mockFiles);
}

export async function seedSampleLibrary(): Promise<LibrarySummary> {
  if (IS_TAURI) return invoke<LibrarySummary>('seed_sample_library');
  if (mockFiles.length > 0) {
    throw new Error('کتابخانه خالی نیست — کتابخانه‌ی نمونه فقط روی کتابخانه‌ی خالی ساخته می‌شود.');
  }
  mockFiles = SAMPLE_FILES.map((f) => ({ ...f, tags: [...f.tags] }));
  return mockSummary();
}

/**
 * Full-replace edit of one file's metadata.
 * Empty subjectName clears the subject; null chapter/lesson clears them.
 */
export async function updateFileMeta(payload: UpdateFileMetaPayload): Promise<LibraryFile> {
  if (IS_TAURI) return invoke<LibraryFile>('update_file_meta', payload);
  const file = mockFiles.find((f) => f.id === payload.fileId);
  if (!file) throw new Error('فایل پیدا نشد.');
  const subjectName = (payload.subjectName ?? '').trim();
  if (subjectName) {
    const existing = mockFiles.find((f) => f.subjectName === subjectName);
    if (existing && existing.subjectId != null) {
      file.subjectId = existing.subjectId;
    } else {
      const nextId = Math.max(0, ...mockFiles.map((f) => f.subjectId ?? 0)) + 1;
      file.subjectId = nextId;
    }
    file.subjectName = subjectName;
  } else {
    file.subjectId = null;
    file.subjectName = null;
  }
  file.chapter = payload.chapter ?? null;
  file.lesson = payload.lesson ?? null;
  file.kind = payload.kind ?? null;
  file.schoolYear = payload.schoolYear ?? null;
  file.note = payload.note ?? '';
  file.tags = [...(payload.tags ?? [])];
  const updated = computeIssues(mockFiles).find((f) => f.id === payload.fileId);
  if (!updated) throw new Error('فایل پیدا نشد.');
  return updated;
}

export async function listTrash(): Promise<TrashEntry[]> {
  if (IS_TAURI) return invoke<TrashEntry[]>('list_trash');
  return [];
}
