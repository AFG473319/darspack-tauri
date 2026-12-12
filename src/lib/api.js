// Frontend ↔ Rust bridge.
//
// In the installed app every call goes to a Tauri command. Outside
// Tauri (plain `vite dev` in a browser) there is no backend, so the same
// functions serve an in-memory sample dataset instead — the UI cannot
// tell the difference, and a visible banner in App.jsx says which mode
// is running. The mock exists for development and screenshots only;
// it never touches a real catalog.

import { invoke } from '@tauri-apps/api/core';
import { matchKey } from './normalize.js';
import { SAMPLE_FILES } from './sample.js';

export const IS_TAURI =
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

// --- duplicate/conflict flagging (mirror of Rust core/dedup.rs) ----------

export function computeIssues(files) {
  const byHash = new Map();
  const byName = new Map();
  for (const f of files) {
    if (!byHash.has(f.sha256)) byHash.set(f.sha256, []);
    byHash.get(f.sha256).push(f.id);
    const key = matchKey(f.originalName);
    if (!byName.has(key)) byName.set(key, []);
    byName.get(key).push(f);
  }
  const nameOf = new Map(files.map((f) => [f.id, matchKey(f.originalName)]));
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

function summarize(files, libraryPath) {
  const subjects = new Map();
  let unclassified = 0;
  for (const f of files) {
    if (f.subjectId == null) unclassified += 1;
    else {
      const cur = subjects.get(f.subjectId) ?? {
        id: f.subjectId,
        name: f.subjectName,
        count: 0,
      };
      cur.count += 1;
      subjects.set(f.subjectId, cur);
    }
  }
  const byHash = new Map();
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

let mockFiles = [];

function mockSummary() {
  return summarize(mockFiles, '(browser preview)');
}

// --- public API (same shapes in both modes) --------------------------------

export async function appInfo() {
  if (IS_TAURI) return invoke('app_info');
  return { version: '0.1.0', libraryPath: '(browser preview)', platform: 'browser' };
}

export async function openLibrary() {
  if (IS_TAURI) return invoke('open_library');
  return mockSummary();
}

export async function listFiles() {
  if (IS_TAURI) return invoke('list_files');
  return computeIssues(mockFiles);
}

export async function seedSampleLibrary() {
  if (IS_TAURI) return invoke('seed_sample_library');
  if (mockFiles.length > 0) {
    throw new Error('کتابخانه خالی نیست — کتابخانه‌ی نمونه فقط روی کتابخانه‌ی خالی ساخته می‌شود.');
  }
  mockFiles = SAMPLE_FILES.map((f) => ({ ...f, tags: [...f.tags] }));
  return mockSummary();
}

/**
 * Full-replace edit of one file's metadata.
 * payload: { fileId, subjectName, chapter, lesson, kind, schoolYear, note, tags }
 * Empty subjectName clears the subject; null chapter/lesson clears them.
 */
export async function updateFileMeta(payload) {
  if (IS_TAURI) return invoke('update_file_meta', payload);
  const file = mockFiles.find((f) => f.id === payload.fileId);
  if (!file) throw new Error('فایل پیدا نشد.');
  const subjectName = (payload.subjectName ?? '').trim();
  if (subjectName) {
    let subject = mockFiles.find((f) => f.subjectName === subjectName);
    if (!subject) {
      const nextId = Math.max(0, ...mockFiles.map((f) => f.subjectId ?? 0)) + 1;
      subject = { subjectId: nextId, subjectName };
    }
    file.subjectId = subject.subjectId;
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
  return computeIssues(mockFiles).find((f) => f.id === payload.fileId);
}

export async function listTrash() {
  if (IS_TAURI) return invoke('list_trash');
  return [];
}
