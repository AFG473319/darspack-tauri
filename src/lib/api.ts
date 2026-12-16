// Frontend ↔ Rust bridge.
//
// In the installed app every call goes to a Tauri command. Outside
// Tauri (plain `vite dev` in a browser) there is no backend, so the same
// functions serve an in-memory sample dataset instead — the UI cannot
// tell the difference, and a visible banner in App.tsx says which mode
// is running. The mock exists for development and screenshots only;
// it never touches a real catalog.
//
// `/?preview=<id>` scripts the mock: fixed starting data, a delay or a
// failure per command, a scripted answer for the file picker. The scenes
// live in preview-scenes.ts, which is loaded on demand.

import { invoke } from '@tauri-apps/api/core';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import { currentSchoolYear } from './format';
import { latinDigits, matchKey } from './normalize';
import { normalizeImportReport } from './import-report';
import { SAMPLE_FILES, type SampleFile } from './sample';
import type { PreviewScene, ScriptedCommand, ScriptedSuggestion } from './preview-scenes';
import type {
  ActivityEntry,
  AppInfo,
  BatchFailure,
  BatchOutcome,
  ExportInfo,
  FeedbackPayload,
  FeedbackResult,
  FileKind,
  ImportReport,
  LanInfo,
  LibraryFile,
  LibraryStats,
  LibrarySummary,
  McpSetupInfo,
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
let mockDetect = false;
let mockLibraryPath: string | null = null;   // set by a scripted move/switch
let mockSeeded = false;   // whether a scene's data was applied

// --- scripted scenes (?preview=<id>) ---------------------------------------
// A scene fixes the mock's starting data and says how each command
// behaves. The module that holds the scenes is loaded on demand, so the
// installed app never carries it.

let scenePromise: Promise<PreviewScene | null> | null = null;

function loadScene(): Promise<PreviewScene | null> {
  if (IS_TAURI) return Promise.resolve(null);
  const id = new URLSearchParams(window.location.search).get('preview');
  if (!id) return Promise.resolve(null);
  scenePromise ??= import('./preview-scenes').then((m) => m.sceneFor(id));
  return scenePromise;
}

/**
 * Applies the scene's data the first time it is needed, then behaves as
 * the command is scripted to: waits, or rejects. Resolves to the scene,
 * or to null in a plain browser preview.
 */
async function scripted(command: ScriptedCommand): Promise<PreviewScene | null> {
  const scene = await loadScene();
  if (!scene) return null;
  if (!mockSeeded) {
    mockSeeded = true;
    mockFiles = (scene.files ?? []).map((f) => ({ ...f, tags: [...f.tags] }));
    // A trash entry carries only what the trash shows; restoring one needs a whole file.
    mockTrash = (scene.trash ?? []).map((entry, i) => ({
      entry,
      file: {
        id: 900_000 + i,
        originalName: entry.originalName,
        storedName: entry.storedName,
        sizeBytes: entry.sizeBytes,
        sha256: `trash-${entry.trashName}`,
        importedAt: entry.deletedAt ?? '',
        subjectId: null,
        subjectName: entry.subjectName,
        chapter: null,
        lesson: null,
        schoolYear: null,
        kind: entry.kind,
        note: '',
        tags: [],
        available: true,
      },
    }));
    mockDetect = scene.detect ?? false;
  }
  const { delayMs, error } = scene.behaviour?.[command] ?? {};
  if (delayMs) await new Promise<void>((resolve) => setTimeout(resolve, delayMs));
  if (error) throw new Error(error);
  return scene;
}

function mockSummary(scene: PreviewScene | null): LibrarySummary {
  return summarize(
    mockFiles,
    mockLibraryPath ?? scene?.libraryPath ?? '(browser preview)',
  );
}

const MOCK_LAN_OFF: LanInfo = {
  running: false,
  pin: '',
  port: 0,
  urls: [],
  qrSvg: '',
  autoStop: true,
  expiresAt: null,
};

/** Sharing info as a scene scripts it; a plain preview shows placeholders. */
function mockLan(scene: PreviewScene | null, running: boolean, autoStop?: boolean): LanInfo {
  if (!running) return MOCK_LAN_OFF;
  const lan = scene?.lan;
  const armed = autoStop ?? lan?.autoStop ?? true;
  return {
    running: true,
    pin: lan?.pin ?? '000000',
    port: lan?.port ?? 0,
    urls: lan?.urls ?? ['(browser preview)'],
    qrSvg: scene?.qrStandIn ?? '',
    autoStop: armed,
    expiresAt: armed
      ? Math.floor(Date.now() / 1000) + (lan?.remainingSec ?? 30 * 60)
      : null,
  };
}

// --- public API (same shapes in both modes) --------------------------------

export async function appInfo(): Promise<AppInfo> {
  if (IS_TAURI) return invoke<AppInfo>('app_info');
  const scene = await scripted('appInfo');
  return {
    version: scene?.version ?? '0.1.0',
    libraryPath: mockLibraryPath ?? scene?.libraryPath ?? '(browser preview)',
    platform: 'browser',
  };
}

/** Resolved MCP setup texts for this machine; placeholders in preview. */
export async function getMcpSetupInfo(): Promise<McpSetupInfo> {
  if (IS_TAURI) return invoke<McpSetupInfo>('mcp_setup_info');
  await scripted('getMcpSetupInfo');
  const serverPath = 'darspack-mcp (browser preview)';
  const commandLine = `${serverPath} --library (browser preview)`;
  return {
    available: true,
    note: '',
    serverPath,
    libraryPath: '(browser preview)',
    commandLine,
    selftestLine: `${commandLine} --selftest`,
    opencodeAddLine: `opencode mcp add darspack -- ${commandLine}`,
    claudeAddLine: `claude mcp add darspack -- ${commandLine}`,
    prompt: [
      '# Connect to DarsPack MCP Server',
      '',
      '(browser preview — the installed app fills in the real paths)',
      '',
      commandLine,
      `${commandLine} --selftest`,
    ].join('\n'),
    mcpConfigJson: JSON.stringify(
      { mcpServers: { darspack: { command: serverPath, args: ['--library', '(browser preview)'] } } },
      null,
      2,
    ),
    opencodeConfigJson: JSON.stringify(
      { mcp: { servers: { darspack: { type: 'local', command: [serverPath, '--library', '(browser preview)'] } } } },
      null,
      2,
    ),
  };
}

export async function openLibrary(): Promise<LibrarySummary> {
  if (IS_TAURI) return invoke<LibrarySummary>('open_library');
  return mockSummary(await scripted('openLibrary'));
}

export async function listFiles(): Promise<LibraryFile[]> {
  if (IS_TAURI) return invoke<LibraryFile[]>('list_files');
  await scripted('listFiles');
  return computeIssues(mockFiles);
}

export async function seedSampleLibrary(): Promise<LibrarySummary> {
  if (IS_TAURI) return invoke<LibrarySummary>('seed_sample_library');
  const scene = await scripted('seedSampleLibrary');
  if (mockFiles.length > 0) {
    throw new Error('کتابخانه خالی نیست — کتابخانه‌ی نمونه فقط روی کتابخانه‌ی خالی ساخته می‌شود.');
  }
  mockFiles = SAMPLE_FILES.map((f) => ({ ...f, tags: [...f.tags] }));
  return mockSummary(scene);
}

/**
 * Full-replace edit of one file's metadata.
 * Empty subjectName clears the subject; null chapter/lesson clears them.
 */
export async function updateFileMeta(payload: UpdateFileMetaPayload): Promise<LibraryFile> {
  if (IS_TAURI) return invoke<LibraryFile>('update_file_meta', payload);
  await scripted('updateFileMeta');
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
export async function openFile(fileId: number, confirmOpen = false): Promise<void> {
  if (IS_TAURI) await invoke('open_file', { fileId, confirmOpen });
}

export async function listTrash(): Promise<TrashEntry[]> {
  if (IS_TAURI) return invoke<TrashEntry[]>('list_trash');
  await scripted('listTrash');
  return mockTrash.map((m) => m.entry);
}

/** Move files to the trash; reports how many moved and which failed. */
export async function deleteFiles(ids: number[]): Promise<BatchOutcome> {
  if (IS_TAURI) return invoke<BatchOutcome>('delete_files', { ids });
  await scripted('deleteFiles');
  let moved = 0;
  const failed: BatchFailure[] = [];
  for (const id of ids) {
    const idx = mockFiles.findIndex((f) => f.id === id);
    if (idx < 0) {
      failed.push({ name: `#${id}`, message: 'فایل پیدا نشد' });
      continue;
    }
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
  return { done: moved, failed };
}

/** Restore trash entries (by trash name) into the library. */
export async function restoreTrash(trashNames: string[]): Promise<BatchOutcome> {
  if (IS_TAURI) return invoke<BatchOutcome>('restore_trash', { trashNames });
  await scripted('restoreTrash');
  let restored = 0;
  const failed: BatchFailure[] = [];
  for (const name of trashNames) {
    const idx = mockTrash.findIndex((m) => m.entry.trashName === name);
    if (idx < 0) {
      failed.push({ name, message: 'فایل زباله پیدا نشد' });
      continue;
    }
    const [item] = mockTrash.splice(idx, 1);
    mockFiles.push(item.file);
    restored += 1;
  }
  return { done: restored, failed };
}

/** Permanently delete trash entries (file + sidecar). */
export async function purgeTrash(trashNames: string[]): Promise<BatchOutcome> {
  if (IS_TAURI) return invoke<BatchOutcome>('purge_trash', { trashNames });
  await scripted('purgeTrash');
  const failed: BatchFailure[] = trashNames
    .filter((name) => !mockTrash.some((m) => m.entry.trashName === name))
    .map((name) => ({ name, message: 'در زباله پیدا نشد' }));
  const before = mockTrash.length;
  mockTrash = mockTrash.filter((m) => !trashNames.includes(m.entry.trashName));
  return { done: before - mockTrash.length, failed };
}

/** Permanently delete everything in the trash. */
export async function emptyTrash(): Promise<BatchOutcome> {
  if (IS_TAURI) return invoke<BatchOutcome>('empty_trash');
  await scripted('emptyTrash');
  const count = mockTrash.length;
  mockTrash = [];
  return { done: count, failed: [] };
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

// A file the picker handed over: a real one, or one a scene scripts.
type PickedFile = {
  name: string;
  size: number;
  read: () => Promise<ArrayBuffer>;
  /** Known in advance; otherwise it is computed from what `read` returns. */
  digest?: string;
  suggestion?: ScriptedSuggestion;
};

async function pickFiles(mode: 'files' | 'folder', scene: PreviewScene | null): Promise<PickedFile[]> {
  if (scene) {
    const files = scene.pick && 'files' in scene.pick ? scene.pick.files : [];
    const encoder = new TextEncoder();
    return files.map((f) => ({
      name: f.name,
      size: f.sizeBytes,
      digest: f.sha256,
      suggestion: f.suggestion,
      read: async () => {
        if (f.unreadable) throw new Error(`cannot read ${f.name}`);
        return encoder.encode(f.name).buffer as ArrayBuffer;
      },
    }));
  }
  const real = await pickBrowserFiles(mode);
  return real.map((f) => ({ name: f.name, size: f.size, read: () => f.arrayBuffer() }));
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
    return normalizeImportReport(
      await invoke<Partial<ImportReport>>('import_files', {
        paths,
        schoolYear: schoolYear || null,
      }),
    );
  }

  const scene = await scripted('importPickedFiles');
  const picked = await pickFiles(mode, scene);
  if (!picked.length) return null;
  const report: ImportReport = { imported: [], skipped: [], failed: [], skippedPaths: [] };
  for (const file of picked) {
    try {
      const sha = file.digest ?? (await sha256Hex(await file.read()));
      const dup = mockFiles.find((f) => f.sha256 === sha);
      if (dup) {
        report.skipped.push({ name: file.name, duplicateOf: dup.originalName });
        continue;
      }
      const id = Math.max(0, ...mockFiles.map((f) => f.id)) + 1;
      const extMatch = file.name.match(/\.[^.]*$/);
      const storedName = `${String(id).padStart(6, '0')}${extMatch ? extMatch[0] : ''}`;
      const guessed = mockSuggest(file.name);
      // What the scene says about a file wins over what its name alone gives.
      const extra = file.suggestion;
      const subject = extra?.subject !== undefined ? extra.subject : guessed.subject;
      const chapter = extra?.chapter !== undefined ? extra.chapter : guessed.chapter;
      const lesson = extra?.lesson !== undefined ? extra.lesson : guessed.lesson;
      const kind = extra?.kind !== undefined ? extra.kind : guessed.kind;
      mockFiles.push({
        id,
        originalName: file.name,
        storedName,
        sizeBytes: file.size,
        sha256: sha,
        importedAt: new Date().toISOString().slice(0, 19),
        subjectId: null,
        subjectName: null,
        chapter,
        lesson,
        schoolYear: schoolYear || null,
        kind,
        note: '',
        tags: [],
        available: true,
      });
      report.imported.push({
        fileId: id,
        subject,
        chapter,
        lesson,
        kind,
        tags: [],
        subjectConfidence: extra?.subjectConfidence ?? null,
        source: extra?.source ?? null,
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

// The mock has no manifest; this stands in for its digest in the report.
const MOCK_MANIFEST_SHA = '3f9a1c7e5b2d4860a1c3e7f2b9d46058';

/** Export a درس‌پک package (empty ids = whole library). */
export async function exportPackage(fileIds: number[]): Promise<ExportInfo | null> {
  if (!IS_TAURI) {
    await scripted('exportPackage');
    return {
      path: '(browser preview)',
      count: fileIds.length || mockFiles.length,
      manifestSha256: MOCK_MANIFEST_SHA,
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
    const scene = await scripted('verifyPackagePicked');
    const picked = await pickFiles('files', scene);
    if (!picked.length) return null;
    return scene?.verify ?? { ok: true, problems: [] };
  }
  const zipPath = firstPicked(await openDialog({ multiple: false, filters: ZIP_FILTER }));
  if (!zipPath) return null;
  return invoke<VerifyReport>('verify_package', { zipPath });
}

/** Pick a package ZIP and import it (classification review follows). */
export async function importPackagePicked(): Promise<ImportReport | null> {
  if (!IS_TAURI) {
    const scene = await scripted('importPackagePicked');
    const picked = await pickFiles('files', scene);
    if (!picked.length) return null;
    return normalizeImportReport(
      scene?.packageImport ?? { imported: [], skipped: [], failed: [picked[0].name] },
    );
  }
  const zipPath = firstPicked(await openDialog({ multiple: false, filters: ZIP_FILTER }));
  if (!zipPath) return null;
  return normalizeImportReport(await invoke<Partial<ImportReport>>('import_package', { zipPath }));
}

/** Export a full-library backup ZIP (catalog snapshot included). */
export async function exportBackup(): Promise<ExportInfo | null> {
  if (!IS_TAURI) {
    await scripted('exportBackup');
    return {
      path: '(browser preview)',
      count: mockFiles.length,
      manifestSha256: MOCK_MANIFEST_SHA,
      missing: [],
      missingCount: 0,
    };
  }
  const dest = await saveDialog({ defaultPath: backupFileName(), filters: ZIP_FILTER });
  if (!dest) return null;
  return invoke<ExportInfo>('export_backup', { dest });
}

export async function getDetectFromContent(): Promise<boolean> {
  if (IS_TAURI) return invoke<boolean>('get_detect_from_content');
  await scripted('getDetectFromContent');
  return mockDetect;
}

export async function setDetectFromContent(value: boolean): Promise<boolean> {
  if (IS_TAURI) return invoke<boolean>('set_detect_from_content', { value });
  await scripted('setDetectFromContent');
  mockDetect = value;
  return value;
}

/** Import an explicit list of paths (used by drag-drop in the webview). */
export async function importPaths(paths: string[]): Promise<ImportReport> {
  if (!IS_TAURI) return { imported: [], skipped: [], failed: paths.map((p) => p.split(/[\\/]/).pop() ?? p), skippedPaths: [] };
  const yearLabel = currentSchoolYear();
  return normalizeImportReport(
    await invoke<Partial<ImportReport>>('import_files', { paths, schoolYear: yearLabel || null }),
  );
}

/** Listen for files dropped on the webview; resolves to an unlisten fn. */
export async function onNativeDragDrop(handlers: {
  onActiveChange: (active: boolean) => void;
  onDrop: (paths: string[]) => void;
}): Promise<() => void> {
  if (!IS_TAURI) return () => undefined;
  const { getCurrentWebview } = await import('@tauri-apps/api/webview');
  return getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === 'enter' || payload.type === 'over') {
      handlers.onActiveChange(true);
    } else if (payload.type === 'leave') {
      handlers.onActiveChange(false);
    } else {
      handlers.onActiveChange(false);
      handlers.onDrop(payload.paths);
    }
  });
}

/** Copy+import the library to another folder and switch to it. */
export async function relocateLibrary(dest: string): Promise<string> {
  if (!IS_TAURI) {
    const scene = await scripted('relocateLibrary');
    const to = scene?.relocateTo;
    if (to) {
      mockLibraryPath = to;
      return to;
    }
    throw new Error('جابهجایی کتابخانه فقط در نسخه نصبشده ممکن است.');
  }
  return invoke<string>('relocate_library', { dest });
}

/** Open another folder as the library without copying anything. */
export async function switchLibrary(dest: string): Promise<string> {
  if (!IS_TAURI) {
    await scripted('switchLibrary');
    mockLibraryPath = dest;
    return dest;
  }
  return invoke<string>('set_library_path', { path: dest });
}

/** Ask for a folder with the native picker (null when cancelled). */
export async function pickLibraryFolder(): Promise<string | null> {
  if (!IS_TAURI) {
    const scene = await scripted('pickLibraryFolder');
    return scene?.relocateTo ?? null;
  }
  const picked = await openDialog({ directory: true, multiple: false });
  return firstPicked(picked);
}

export async function getStats(): Promise<LibraryStats> {
  if (!IS_TAURI) {
    const scene = await scripted('getStats');
    const computed: LibraryStats = {
      fileCount: mockFiles.length,
      totalBytes: mockFiles.reduce((sum, f) => sum + f.sizeBytes, 0),
      dedupBytesSaved: 0,
      unclassifiedCount: mockFiles.filter((f) => f.subjectId == null).length,
      perSubject: [],
      perKind: [],
    };
    return scene?.stats ? { ...computed, ...scene.stats } : computed;
  }
  return invoke<LibraryStats>('get_stats');
}

export async function getHistory(): Promise<ActivityEntry[]> {
  if (!IS_TAURI) return (await scripted('getHistory'))?.history ?? [];
  return invoke<ActivityEntry[]>('get_history');
}

export async function submitFeedback(payload: FeedbackPayload): Promise<FeedbackResult> {
  if (!IS_TAURI) {
    const scene = await scripted('submitFeedback');
    return (
      scene?.feedback ?? {
        savedLocally: true,
        posted: false,
        queued: false,
        message: '(browser preview)',
      }
    );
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

export async function lanStatus(): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_status');
  const scene = await scripted('lanStatus');
  return mockLan(scene, scene?.lan?.running ?? false);
}

export async function lanStart(autoStop = true): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_start', { autoStop });
  return mockLan(await scripted('lanStart'), true, autoStop);
}

/** Arm or disarm the 30-minute auto-stop of the running session. */
export async function lanSetAutoStop(autoStop: boolean): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_set_auto_stop', { autoStop });
  const scene = await scripted('lanSetAutoStop');
  return mockLan(scene, scene?.lan?.running ?? true, autoStop);
}

export async function lanStop(): Promise<LanInfo> {
  if (IS_TAURI) return invoke<LanInfo>('lan_stop');
  await scripted('lanStop');
  return mockLan(null, false);
}

/** Restore a backup into an empty folder and switch the library to it. */
export async function restoreBackup(): Promise<LibrarySummary | null> {
  if (!IS_TAURI) {
    const scene = await scripted('restoreBackup');
    if (!scene?.restores) {
      throw new Error('بازیابی پشتیبان در پیش‌نمایش مرورگر ممکن نیست؛ از نسخه‌ی نصب‌شده استفاده کن.');
    }
    return mockSummary(scene);
  }
  const zipPath = firstPicked(await openDialog({ multiple: false, filters: ZIP_FILTER }));
  if (!zipPath) return null;
  const dest = firstPicked(await openDialog({ directory: true, multiple: false }));
  if (!dest) return null;
  return invoke<LibrarySummary>('restore_backup', { zipPath, dest });
}
