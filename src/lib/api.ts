// Frontend ↔ Rust bridge.
//
// In the installed app every call goes to a Tauri command. Outside
// Tauri (plain `vite dev` in a browser) there is no backend, so the same
// functions serve an in-memory sample dataset instead — the UI cannot
// tell the difference, and a visible banner in App.tsx says which mode
// is running. The mock exists for development and screenshots only;
// it never touches a real catalog.

import { invoke } from '@tauri-apps/api/core';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import { latinDigits, matchKey } from './normalize';
import { SAMPLE_FILES, type SampleFile } from './sample';
import type {
  ActivityEntry,
  AppInfo,
  ExportInfo,
  FeedbackPayload,
  FeedbackResult,
  FileKind,
  ImportReport,
  LanInfo,
  LibraryFile,
  LibraryStats,
  LibrarySummary,
  SubjectCount,
  TrashEntry,
  UpdateFileMetaPayload,
  VerifyReport,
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
let mockTrash: { entry: TrashEntry; file: SampleFile }[] = [];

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

/** Open one stored file in the OS default viewer (installed app only). */
export async function openFile(fileId: number): Promise<void> {
  if (IS_TAURI) await invoke('open_file', { fileId });
}

export async function listTrash(): Promise<TrashEntry[]> {
  if (IS_TAURI) return invoke<TrashEntry[]>('list_trash');
  return mockTrash.map((m) => m.entry);
}

/** Move files to the trash. Returns how many were moved. */
export async function deleteFiles(ids: number[]): Promise<number> {
  if (IS_TAURI) return invoke<number>('delete_files', { ids });
  let moved = 0;
  for (const id of ids) {
    const idx = mockFiles.findIndex((f) => f.id === id);
    if (idx < 0) continue;
    const [file] = mockFiles.splice(idx, 1);
    let trashName = file.storedName;
    let n = 1;
    while (mockTrash.some((m) => m.entry.trashName === trashName)) {
      trashName = `${file.storedName}~${n}`;
      n += 1;
    }
    mockTrash.push({
      entry: {
        trashName,
        storedName: file.storedName,
        originalName: file.originalName,
        subjectName: file.subjectName,
        kind: file.kind,
        sizeBytes: file.sizeBytes,
        deletedAt: new Date().toISOString().slice(0, 19),
      },
      file,
    });
    moved += 1;
  }
  return moved;
}

/** Restore trash entries (by trash name) into the library. */
export async function restoreTrash(trashNames: string[]): Promise<number> {
  if (IS_TAURI) return invoke<number>('restore_trash', { trashNames });
  let restored = 0;
  for (const name of trashNames) {
    const idx = mockTrash.findIndex((m) => m.entry.trashName === name);
    if (idx < 0) continue;
    const [item] = mockTrash.splice(idx, 1);
    mockFiles.push(item.file);
    restored += 1;
  }
  return restored;
}

/** Permanently delete trash entries (file + sidecar). */
export async function purgeTrash(trashNames: string[]): Promise<number> {
  if (IS_TAURI) return invoke<number>('purge_trash', { trashNames });
  const before = mockTrash.length;
  mockTrash = mockTrash.filter((m) => !trashNames.includes(m.entry.trashName));
  return before - mockTrash.length;
}

/** Permanently delete everything in the trash. */
export async function emptyTrash(): Promise<number> {
  if (IS_TAURI) return invoke<number>('empty_trash');
  const count = mockTrash.length;
  mockTrash = [];
  return count;
}

// --- import ------------------------------------------------------------------

// Simplified filename suggestion for the browser-preview mock only; the
// installed app always uses the Rust core's full suggest module.
const MOCK_SUBJECTS = [
  'ریاضی', 'علوم تجربی', 'زیست‌شناسی', 'شیمی', 'فیزیک', 'فارسی', 'عربی',
  'دینی', 'انگلیسی', 'مطالعات اجتماعی', 'هنر', 'کار و فناوری',
];

function mockSuggest(name: string): {
  subject: string | null;
  chapter: number | null;
  lesson: number | null;
  kind: FileKind | null;
} {
  const stem = name.replace(/\.[^.]*$/, '');
  const key = matchKey(latinDigits(stem));
  let subject: string | null = null;
  for (const s of [...MOCK_SUBJECTS].sort((a, b) => b.length - a.length)) {
    if (key.includes(matchKey(s))) {
      subject = s;
      break;
    }
  }
  if (!subject && key.includes(matchKey('علوم'))) subject = 'علوم تجربی';
  const chapterMatch = key.match(/فصل\s*(\d{1,2})(?!\d)/);
  const lessonMatch = key.match(/درس\s*(\d{1,2})(?!\d)/);
  const kindHints: [string, FileKind][] = [
    ['نمونه سوال', 'نمونه‌سوال'],
    ['جزوه', 'جزوه'],
    ['خلاصه', 'جزوه'],
    ['کاربرگ', 'کاربرگ'],
    ['تکلیف', 'تکلیف'],
  ];
  let kind: FileKind | null = null;
  for (const [hint, k] of kindHints) {
    if (key.includes(matchKey(hint))) {
      kind = k;
      break;
    }
  }
  return {
    subject,
    chapter: chapterMatch ? Number(chapterMatch[1]) : null,
    lesson: lessonMatch ? Number(lessonMatch[1]) : null,
    kind,
  };
}

function pickBrowserFiles(mode: 'files' | 'folder'): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement('input');
    input.type = 'file';
    input.multiple = true;
    if (mode === 'folder') input.setAttribute('webkitdirectory', '');
    input.style.display = 'none';
    document.body.appendChild(input);
    input.addEventListener('change', () => {
      const files = Array.from(input.files ?? []);
      input.remove();
      resolve(files);
    });
    input.addEventListener('cancel', () => {
      input.remove();
      resolve([]);
    });
    input.click();
  });
}

async function sha256Hex(buffer: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', buffer);
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/**
 * Open the native picker and import the chosen files/folder.
 * Returns the import report, or null when the picker was cancelled.
 */
export async function importPickedFiles(
  mode: 'files' | 'folder',
  schoolYear: string,
): Promise<ImportReport | null> {
  if (IS_TAURI) {
    const picked = await openDialog(
      mode === 'folder' ? { directory: true, multiple: false } : { multiple: true },
    );
    if (!picked) return null;
    const paths = Array.isArray(picked) ? picked : [picked];
    if (!paths.length) return null;
    return invoke<ImportReport>('import_files', {
      paths,
      schoolYear: schoolYear || null,
    });
  }

  const pickedFiles = await pickBrowserFiles(mode);
  if (!pickedFiles.length) return null;
  const report: ImportReport = { imported: [], skipped: [], failed: [] };
  for (const file of pickedFiles) {
    try {
      const sha = await sha256Hex(await file.arrayBuffer());
      const dup = mockFiles.find((f) => f.sha256 === sha);
      if (dup) {
        report.skipped.push({ name: file.name, duplicateOf: dup.originalName });
        continue;
      }
      const id = Math.max(0, ...mockFiles.map((f) => f.id)) + 1;
      const extMatch = file.name.match(/\.[^.]*$/);
      const storedName = `${String(id).padStart(6, '0')}${extMatch ? extMatch[0] : ''}`;
      const sug = mockSuggest(file.name);
      mockFiles.push({
        id,
        originalName: file.name,
        storedName,
        sizeBytes: file.size,
        sha256: sha,
        importedAt: new Date().toISOString().slice(0, 19),
        subjectId: null,
        subjectName: null,
        chapter: sug.chapter,
        lesson: sug.lesson,
        schoolYear: schoolYear || null,
        kind: sug.kind,
        note: '',
        tags: [],
        available: true,
      });
      report.imported.push({
        fileId: id,
        subject: sug.subject,
        chapter: sug.chapter,
        lesson: sug.lesson,
        kind: sug.kind,
        tags: [],
        subjectConfidence: null,
        source: null,
      });
    } catch {
      report.failed.push(file.name);
    }
  }
  return report;
}

// --- packages & backup ---------------------------------------------------------

function backupFileName(): string {
  try {
    const parts = new Intl.DateTimeFormat('en-u-ca-persian', {
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
    }).formatToParts(new Date());
    const get = (type: string): string =>
      parts.find((p) => p.type === type)?.value ?? '';
    const y = get('year');
    const m = get('month').padStart(2, '0');
    const d = get('day').padStart(2, '0');
    if (y && m && d) return `darspack-backup-${y}-${m}-${d}.zip`;
  } catch {
    // fall through to the plain name
  }
  return 'darspack-backup.zip';
}

const ZIP_FILTER = [{ name: 'DarsPack package', extensions: ['zip'] }];

function firstPicked(picked: string | string[] | null): string | null {
  if (!picked) return null;
  const value = Array.isArray(picked) ? picked[0] : picked;
  return value ?? null;
}

/** Export a درس‌پک package (empty ids = whole library). */
export async function exportPackage(fileIds: number[]): Promise<ExportInfo | null> {
  if (!IS_TAURI) {
    return {
      path: '(browser preview)',
      count: fileIds.length || mockFiles.length,
      manifestSha256: 'mock-manifest-sha',
      missing: [],
      missingCount: 0,
    };
  }
  const dest = await saveDialog({
    defaultPath: 'darspack-package.zip',
    filters: ZIP_FILTER,
  });
  if (!dest) return null;
  return invoke<ExportInfo>('export_package', { dest, fileIds });
}

/** Pick a package ZIP and verify it against its manifest. */
export async function verifyPackagePicked(): Promise<VerifyReport | null> {
  if (!IS_TAURI) {
    const files = await pickBrowserFiles('files');
    if (!files.length) return null;
    return { ok: true, problems: [] };
  }
  const zipPath = firstPicked(await openDialog({ multiple: false, filters: ZIP_FILTER }));
  if (!zipPath) return null;
  return invoke<VerifyReport>('verify_package', { zipPath });
}

/** Pick a package ZIP and import it (classification review follows). */
export async function importPackagePicked(): Promise<ImportReport | null> {
  if (!IS_TAURI) {
    const files = await pickBrowserFiles('files');
    if (!files.length) return null;
    return { imported: [], skipped: [], failed: [files[0].name] };
  }
  const zipPath = firstPicked(await openDialog({ multiple: false, filters: ZIP_FILTER }));
  if (!zipPath) return null;
  return invoke<ImportReport>('import_package', { zipPath });
}

/** Export a full-library backup ZIP (catalog snapshot included). */
export async function exportBackup(): Promise<ExportInfo | null> {
  if (!IS_TAURI) {
    return {
      path: '(browser preview)',
      count: mockFiles.length,
      manifestSha256: 'mock-manifest-sha',
      missing: [],
      missingCount: 0,
    };
  }
  const dest = await saveDialog({ defaultPath: backupFileName(), filters: ZIP_FILTER });
  if (!dest) return null;
  return invoke<ExportInfo>('export_backup', { dest });
}

let mockDetect = false;

export async function getDetectFromContent(): Promise<boolean> {
  if (IS_TAURI) return invoke<boolean>('get_detect_from_content');
  return mockDetect;
}

export async function setDetectFromContent(value: boolean): Promise<boolean> {
  if (IS_TAURI) return invoke<boolean>('set_detect_from_content', { value });
  mockDetect = value;
  return value;
}

/** Import an explicit list of paths (used by drag-drop in the webview). */
export async function importPaths(paths: string[]): Promise<ImportReport> {
  if (!IS_TAURI) return { imported: [], skipped: [], failed: paths.map((p) => p.split(/[\\/]/).pop() ?? p) };
  const schoolYear = new Intl.DateTimeFormat('en-u-ca-persian', {
    year: 'numeric', month: 'numeric',
  }).formatToParts(new Date());
  const y = Number(schoolYear.find((p) => p.type === 'year')?.value ?? 0);
  const m = Number(schoolYear.find((p) => p.type === 'month')?.value ?? 0);
  const yearLabel = y && m ? `${m >= 7 ? y : y - 1}-${m >= 7 ? y + 1 : y}` : '';
  return invoke<ImportReport>('import_files', { paths, schoolYear: yearLabel || null });
}

/** Copy+import the library to another folder and switch to it. */
export async function relocateLibrary(dest: string): Promise<string> {
  if (!IS_TAURI) throw new Error('جابهجایی کتابخانه فقط در نسخه نصبشده ممکن است.');
  return invoke<string>('relocate_library', { dest });
}

export async function getStats(): Promise<LibraryStats> {
  if (!IS_TAURI) {
    return {
      fileCount: mockFiles.length,
      totalBytes: mockFiles.reduce((sum, f) => sum + f.sizeBytes, 0),
      dedupBytesSaved: 0,
      unclassifiedCount: mockFiles.filter((f) => f.subjectId == null).length,
      perSubject: [],
      perKind: [],
    };
  }
  return invoke<LibraryStats>('get_stats');
}

export async function getHistory(): Promise<ActivityEntry[]> {
  if (!IS_TAURI) return [];
  return invoke<ActivityEntry[]>('get_history');
}

export async function submitFeedback(payload: FeedbackPayload): Promise<FeedbackResult> {
  if (!IS_TAURI) {
    return {
      savedLocally: true,
      posted: false,
      queued: false,
      message: '(browser preview)',
    };
  }
  return invoke<FeedbackResult>('submit_feedback', { payload });
}

export async function getFeedbackDraft(): Promise<Record<string, unknown>> {
  if (!IS_TAURI) return {};
  const value = await invoke<unknown>('get_feedback_draft');
  return value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
}

export async function saveFeedbackDraft(draft: Record<string, unknown>): Promise<void> {
  if (IS_TAURI) await invoke('save_feedback_draft', { draft });
}

export async function clearFeedbackDraft(): Promise<void> {
  if (IS_TAURI) await invoke('clear_feedback_draft');
}

const MOCK_LAN_OFF: LanInfo = {
  running: false,
  pin: '',
  port: 0,
  urls: [],
  qrSvg: '',
  expiresAt: null,
};

export async function lanStatus(): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_status');
  return MOCK_LAN_OFF;
}

export async function lanStart(): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_start');
  return {
    running: true,
    pin: '000000',
    port: 0,
    urls: ['(browser preview)'],
    qrSvg: '',
    expiresAt: Math.floor(Date.now() / 1000) + 30 * 60,
  };
}

export async function lanStop(): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_stop');
  return MOCK_LAN_OFF;
}

/** Restore a backup into an empty folder and switch the library to it. */
export async function restoreBackup(): Promise<LibrarySummary | null> {
  if (!IS_TAURI) {
    throw new Error('بازیابی پشتیبان در پیش‌نمایش مرورگر ممکن نیست؛ از نسخه‌ی نصب‌شده استفاده کن.');
  }
  const zipPath = firstPicked(await openDialog({ multiple: false, filters: ZIP_FILTER }));
  if (!zipPath) return null;
  const dest = firstPicked(await openDialog({ directory: true, multiple: false }));
  if (!dest) return null;
  return invoke<LibrarySummary>('restore_backup', { zipPath, dest });
}
