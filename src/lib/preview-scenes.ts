// Scene scripts for screenshot runs.
//
// Opening the page as `/?preview=<id>` puts the browser-preview backend
// (api.ts) on one scripted scene: fixed starting data, and a delay or a
// failure per command. The same build is then driven and captured by
// scripts/screenshots/. Everything here is synthetic and fictional, like
// sample.ts: nothing touches a real catalog.
//
// The module is loaded on demand by api.ts, so it is not part of the
// installed app's bundle.
import { persianDigits } from './normalize';
import { SAMPLE_FILES, type SampleFile } from './sample';
import type {
  ActivityEntry,
  FeedbackResult,
  FileKind,
  ImportReport,
  LibraryStats,
  TrashEntry,
  VerifyReport,
} from './types';

/** The backend commands a scene can slow down or make fail. */
export type ScriptedCommand =
  | 'appInfo'
  | 'getMcpSetupInfo'
  | 'openLibrary'
  | 'listFiles'
  | 'seedSampleLibrary'
  | 'updateFileMeta'
  | 'listTrash'
  | 'deleteFiles'
  | 'restoreTrash'
  | 'purgeTrash'
  | 'emptyTrash'
  | 'importPickedFiles'
  | 'importPackagePicked'
  | 'exportPackage'
  | 'verifyPackagePicked'
  | 'exportBackup'
  | 'getDetectFromContent'
  | 'setDetectFromContent'
  | 'getStats'
  | 'getHistory'
  | 'lanStatus'
  | 'lanStart'
  | 'lanStop'
  | 'lanSetAutoStop'
  | 'submitFeedback'
  | 'relocateLibrary'
  | 'switchLibrary'
  | 'pickLibraryFolder'
  | 'restoreBackup';

export type CommandBehaviour = {
  /** Milliseconds to wait before answering. */
  delayMs?: number;
  /** Reject with this message instead of answering. */
  error?: string;
};

/** What the classifier suggests for a scripted file, where that differs
 * from what its name alone would give. */
export type ScriptedSuggestion = {
  subject?: string | null;
  chapter?: number | null;
  lesson?: number | null;
  kind?: FileKind | null;
  source?: string | null;
  subjectConfidence?: string | null;
};

/** One file a scripted picker hands over, in place of a real one. */
export type ScriptedFile = {
  name: string;
  sizeBytes: number;
  /** A made-up digest; one already in the library makes this a duplicate. */
  sha256?: string;
  /** Cannot be read, as a damaged file cannot. */
  unreadable?: boolean;
  suggestion?: ScriptedSuggestion;
};

export type ScriptedPick = { cancel: true } | { files: ScriptedFile[] };

export type LanScript = {
  running: boolean;
  pin?: string;
  port?: number;
  urls?: string[];
  /** Whether the 30-minute auto-stop is armed (defaults to armed). */
  autoStop?: boolean;
  /** Seconds left before sharing turns itself off. */
  remainingSec?: number;
};

export type PreviewScene = {
  /** The name in `/?preview=<id>`. */
  id: string;
  version?: string;
  libraryPath?: string;
  files?: SampleFile[];
  trash?: TrashEntry[];
  history?: ActivityEntry[];
  /** Replaces the figures computed from `files`; the computed ones fill the gaps. */
  stats?: Partial<LibraryStats>;
  detect?: boolean;
  lan?: LanScript;
  /** The picker's answer; a scene without one cancels every picker. */
  pick?: ScriptedPick;
  verify?: VerifyReport;
  /** What importing a package reports. */
  packageImport?: ImportReport;
  feedback?: FeedbackResult;
  /** The library path a relocation ends on. */
  relocateTo?: string;
  /** Whether restoring a backup succeeds. */
  restores?: boolean;
  /** A stand-in for the QR code the core renders for a sharing URL. */
  qrStandIn: string;
  behaviour?: Partial<Record<ScriptedCommand, CommandBehaviour>>;
};

// --- builders -----------------------------------------------------------------

const SUBJECTS = [
  'ریاضی', 'فیزیک', 'شیمی', 'زیست‌شناسی', 'علوم تجربی', 'ادبیات فارسی', 'عربی', 'دینی',
  'زبان انگلیسی', 'تاریخ', 'جغرافی', 'مطالعات اجتماعی', 'هندسه', 'آمار و احتمال',
];

const KIND_NOUNS: [FileKind, string][] = [
  ['جزوه', 'جزوه'],
  ['نمونه‌سوال', 'نمونه‌سوال'],
  ['کاربرگ', 'کاربرگ'],
  ['تکلیف', 'تکلیف'],
  ['سایر', 'فایل'],
];

const EXTENSIONS = ['.pdf', '.docx', '.pptx', '.jpg', '.zip', '.mp4'];

function file(id: number, originalName: string, patch: Partial<SampleFile> = {}): SampleFile {
  const dot = originalName.lastIndexOf('.');
  return {
    id,
    originalName,
    storedName: `${String(id).padStart(6, '0')}${dot > 0 ? originalName.slice(dot) : ''}`,
    sizeBytes: 8_192 + id * 1_531,
    // Its own digest: the id in hex, repeated, so equal ones stand out in the data.
    sha256: id.toString(16).padStart(4, '0').repeat(16),
    importedAt: '2026-10-01T09:00:00',
    subjectId: null,
    subjectName: null,
    chapter: null,
    lesson: null,
    schoolYear: '1405-1406',
    kind: null,
    note: '',
    tags: [],
    available: true,
    ...patch,
  };
}

function sampleFiles(): SampleFile[] {
  return SAMPLE_FILES.map((f) => ({ ...f, tags: [...f.tags] }));
}

function trashEntry(
  id: number,
  originalName: string,
  patch: Partial<TrashEntry> = {},
): TrashEntry {
  const dot = originalName.lastIndexOf('.');
  const storedName = `${String(id).padStart(6, '0')}${dot > 0 ? originalName.slice(dot) : ''}`;
  return {
    trashName: storedName,
    storedName,
    originalName,
    subjectName: 'ریاضی',
    kind: 'جزوه',
    sizeBytes: 240_576 + id * 97_431,
    deletedAt: '2026-11-20T09:15:00',
    ...patch,
  };
}

const TRASH: TrashEntry[] = [
  trashEntry(14, 'جزوه ریاضی فصل ۱ - نسخه‌ی قدیمی.pdf'),
  trashEntry(27, 'نمونه‌سوال زیست‌شناسی فصل ۳ - نوبت اول - همراه با پاسخ‌نامه‌ی تشریحی و بارم‌بندی (بازنویسی‌شده).docx', {
    subjectName: 'زیست‌شناسی',
    kind: 'نمونه‌سوال',
    sizeBytes: 4_812_006,
    deletedAt: '2026-11-28T10:12:00',
  }),
  trashEntry(31, 'IMG_20261030_074412.jpg', {
    subjectName: null,
    kind: null,
    sizeBytes: 3_660_214,
    deletedAt: null,
  }),
  trashEntry(45, 'کاربرگ علوم تجربی درس ۴.txt', {
    subjectName: 'علوم تجربی',
    kind: 'کاربرگ',
    deletedAt: '2026-12-02T21:57:00',
  }),
  trashEntry(52, 'تکلیف هفته‌ی سوم - عربی.docx', {
    subjectName: 'عربی',
    kind: 'تکلیف',
    deletedAt: '2026-12-05T08:03:00',
  }),
  trashEntry(63, 'Chemistry_101_Chapter_3_Worksheet_v2_FINAL_final.pdf', {
    subjectName: 'شیمی',
    kind: 'کاربرگ',
    deletedAt: '2026-12-11T17:30:00',
  }),
];

// The action keys and detail wording are the ones the core writes
// (`db::log` calls in src-tauri/src); the last entry uses a key the
// frontend does not know, to show how an unknown one is labelled.
const HISTORY: ActivityEntry[] = [
  ['2026-12-12T18:40:00', 'edit', 'جزوه ریاضی فصل ۲.txt'],
  ['2026-12-12T18:02:00', 'web_upload', 'IMG_20261212_180203.jpg'],
  ['2026-12-11T20:14:00', 'import', '7 files'],
  ['2026-12-11T20:11:00', 'feedback', 'پیشنهاد'],
  ['2026-12-10T16:45:00', 'delete_to_trash', '2 files'],
  ['2026-12-09T09:20:00', 'restore_from_trash', '1 files'],
  ['2026-12-08T19:05:00', 'purge_trash', '4 files'],
  ['2026-12-07T14:52:00', 'import_package', '12 files'],
  ['2026-12-06T11:31:00', 'mcp_classify', 'کاربرگ علوم تجربی درس ۴.txt'],
  ['2026-12-05T22:08:00', 'mcp_export', 'darspack-package.zip'],
  ['2026-12-04T10:00:00', 'mcp_backup', 'darspack-backup-1405-09-13.zip'],
  ['2026-12-03T13:17:00', 'sync_meta', 'a1b2c3d4e5f6…'],
  ['2026-12-01T08:00:00', 'seed_sample', '9 files'],
  ['2026-11-28T07:12:00', 'migrate', 'schema v3'],
  ['2026-11-27T19:44:00', 'resize_library', ''],
].map(([ts, action, detail], i) => ({ id: i + 1, ts, action, detail }));

const RICH_STATS: Partial<LibraryStats> = {
  fileCount: 2_317,
  totalBytes: 5_821_450_112,
  dedupBytesSaved: 963_112_640,
  unclassifiedCount: 41,
  perSubject: [
    ['ریاضی', 612],
    ['فیزیک', 388],
    ['شیمی', 301],
    ['زیست‌شناسی', 274],
    ['ادبیات فارسی', 226],
    ['عربی', 188],
    ['دینی', 121],
    ['زبان انگلیسی', 99],
    ['تاریخ', 58],
    ['جغرافی', 31],
    ['هنر', 12],
    ['کار و فناوری', 7],
  ],
  perKind: [
    ['جزوه', 1_104],
    ['نمونه‌سوال', 803],
    ['کاربرگ', 262],
    ['تکلیف', 101],
    ['سایر', 47],
  ],
};

// The problem wording is the one the core's verify step writes
// (src-tauri/src/core/package.rs).
const VERIFY_PROBLEMS: VerifyReport = {
  ok: false,
  problems: [
    'فایل بسته معتبر نیست یا باز نشد',
    'گم‌شده: جزوه ریاضی فصل ۲.pdf (files/000012.pdf)',
    'گم‌شده: نمونه‌سوال فیزیک.pdf (None)',
    'اندازه‌ی فایل متفاوت است: کاربرگ علوم تجربی درس ۴.pdf',
    'خراب یا تغییرکرده: جزوه شیمی فصل ۱.pdf',
    'خراب یا ناخوانا: اسکن.jpg',
    'فایل اضافه در بسته: files/000099.tmp',
  ],
};

const REFUSED = 'عملیات انجام نشد؛ فایل یا پوشه در استفاده است.';
const LAN_REFUSED = 'سرور شبکه راه‌اندازی نشد؛ درگاه ۴۳۱۲۵ در استفاده است.';
const LIBRARY_REFUSED = 'پوشه‌ی کتابخانه باز نشد؛ دسترسی رد شد.';

const DEFAULT_LAN = { pin: '482913', port: 43_125, urls: ['http://192.168.1.14:43125'] };

function largeLibrary(count: number): SampleFile[] {
  // Newest first, the order the core lists a library in.
  const files: SampleFile[] = [];
  for (let n = count; n >= 1; n -= 1) {
    const [kind, noun] = KIND_NOUNS[n % KIND_NOUNS.length];
    const subject = n % 11 === 0 ? null : SUBJECTS[n % SUBJECTS.length];
    const chapter = n % 4 === 0 ? null : (n % 9) + 1;
    const title = `${noun} ${subject ?? 'عمومی'}${chapter ? ` فصل ${persianDigits(chapter)}` : ''}`;
    files.push(
      file(n, `${title}${EXTENSIONS[n % EXTENSIONS.length]}`, {
        sizeBytes: 40_000 + ((n * 7_919) % 3_800_000),
        importedAt: `2026-${String(7 + ((n * 3) % 6)).padStart(2, '0')}-${String(1 + (n % 28)).padStart(2, '0')}T${String(n % 24).padStart(2, '0')}:${String((n * 7) % 60).padStart(2, '0')}:00`,
        subjectId: subject ? SUBJECTS.indexOf(subject) + 1 : null,
        subjectName: subject,
        chapter,
        lesson: n % 3 === 0 ? (n % 5) + 1 : null,
        kind: kind === 'سایر' && n % 2 === 0 ? null : kind,
        schoolYear: n % 5 === 0 ? '1404-1405' : '1405-1406',
        tags: n % 6 === 0 ? ['مهم', 'امتحان'] : [],
        note: n % 13 === 0 ? 'قبل از امتحان مرور شود.' : '',
      }),
    );
  }
  // Exact copies, and one name carried by two different files.
  for (const [a, b] of [[12, 78], [40, 97], [65, 121]]) {
    files[count - a].sha256 = files[count - b].sha256;
  }
  files[count - 30].originalName = files[count - 86].originalName;
  return files;
}

function issueLibrary(): SampleFile[] {
  const shared = file(11, 'جزوه هندسه فصل ۱.pdf', {
    subjectId: 13,
    subjectName: 'هندسه',
    chapter: 1,
    kind: 'جزوه',
  });
  const exam = file(14, 'نمونه‌سوال شیمی فصل ۴.pdf', {
    subjectId: 3,
    subjectName: 'شیمی',
    chapter: 4,
    kind: 'نمونه‌سوال',
  });
  const worksheet = file(18, 'کاربرگ تاریخ.pdf', {
    subjectId: 10,
    subjectName: 'تاریخ',
    kind: 'کاربرگ',
  });
  return [
    ...sampleFiles(),
    shared,
    { ...shared, id: 12, storedName: '000012.pdf' },                       // exact duplicate
    { ...shared, id: 13, storedName: '000013.pdf', originalName: 'کپی جزوه هندسه.pdf' },
    exam,
    { ...exam, id: 15, storedName: '000015.pdf', sizeBytes: 1_118_208 },  // same name, other content
    file(16, 'جزوه جغرافی درس ۲.pdf', { available: false, subjectId: 11, subjectName: 'جغرافی', lesson: 2, kind: 'جزوه' }),
    { ...worksheet, id: 17, storedName: '000017.pdf', available: false },
    worksheet,
    { ...exam, id: 19, storedName: '000019.pdf', sha256: shared.sha256, available: false, subjectId: null, subjectName: null },
  ];
}

function longTextLibrary(): SampleFile[] {
  const longNote =
    'این جزوه را برای مرور قبل از امتحان نوبت اول جمع کرده‌ام. فصل‌های یک تا سه را باید دو بار بخوانم؛ ' +
    'تمرین‌های صفحه‌ی ۴۸ تا ۶۲ را هنوز حل نکرده‌ام. سؤال‌های کنکور سال ۱۳۹۸ و ۱۴۰۲ با این جزوه هم‌خوانی ندارند ' +
    'و باید از کتاب مدرسه چک شوند.\nبرای هفته‌ی بعد: خلاصه‌ی فصل ۴ بنویسم و با نمونه‌سوال‌های فایل کناری مقایسه کنم.';
  return [
    file(1, 'جزوه‌ی جامع مبانی ریاضی و آمار برای پایه‌ی یازدهم رشته‌ی ریاضی و فیزیک - نیم‌سال اول - فصل‌های یک تا پنج با حل تمرین‌های کتاب و سؤالات کنکور سال‌های ۱۳۹۰ تا ۱۴۰۴ ویرایش استاد نمونی (پیش‌نویس).pdf', {
      sizeBytes: 3_821_450_112,
      subjectId: 1,
      subjectName: 'ریاضی',
      chapter: 5,
      lesson: 12,
      kind: 'جزوه',
      note: longNote,
      tags: ['مهم', 'امتحان', 'کنکور', 'نوبت اول', 'حل تمرین', 'فصل ۱', 'فصل ۲', 'فصل ۳', 'فصل ۴', 'فصل ۵', 'مرور', 'پیش‌نویس'],
    }),
    file(2, 'Grade11_Mathematics_Advanced_Algebra_Trigonometry_Workbook_Revised_Edition_With_Solutions_Vol2_Scan_HighQuality.pdf', {
      sizeBytes: 184_549_376,
      subjectId: 1,
      subjectName: 'ریاضی',
      kind: 'جزوه',
    }),
    file(3, 'نمونه‌سوال Chemistry 101 - فصل 3 (Organic) — پاییز 2026.pdf', {
      subjectId: 3,
      subjectName: 'شیمی',
      chapter: 3,
      kind: 'نمونه‌سوال',
      tags: ['english', 'فارسی', 'mixed & special:tags/with*chars'],
    }),
    file(4, 'اسکن 0001.jpg', { sizeBytes: 0, schoolYear: null }),
    file(5, 'جزوه دینی.pdf', { sizeBytes: 1, subjectId: 8, subjectName: 'دینی', kind: 'جزوه' }),
    file(6, '📌 مهم - جزوه فیزیک فصل ۲.pdf', {
      subjectId: 2,
      subjectName: 'فیزیک',
      chapter: 2,
      kind: 'جزوه',
      schoolYear: '1404-1405',
    }),
    file(7, 'کاربرگ زبان انگلیسی Units 1–3.pdf', {
      available: false,
      subjectId: 9,
      subjectName: 'زبان انگلیسی',
      kind: 'کاربرگ',
    }),
    file(8, 'تکلیف.pptx', { kind: 'تکلیف', schoolYear: '۱۴۰۵–۱۴۰۶ (نیم‌سال اول)' }),
    file(9, 'فایل بدون درس و نوع و تاریخ.mp4', { schoolYear: null, kind: null }),
    file(10, 'سایر - حل تمرین.zip', { kind: 'سایر', subjectId: 14, subjectName: 'آمار و احتمال' }),
  ];
}

// A static, deliberately unscannable stand-in with the size and shape of
// the SVG the core renders for a sharing URL: the browser preview has no
// LAN server, so there is no URL to encode.
const QR_STAND_IN: string = (() => {
  const modules = 29;
  const quietZone = 2;
  const unit = 8;
  const side = (modules + quietZone * 2) * unit;
  const inFinder = (x: number, y: number, fx: number, fy: number): boolean => {
    const dx = x - fx;
    const dy = y - fy;
    if (dx < 0 || dx > 6 || dy < 0 || dy > 6) return false;
    return dx === 0 || dx === 6 || dy === 0 || dy === 6 || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4);
  };
  const dark = (x: number, y: number): boolean => {
    if (inFinder(x, y, 0, 0) || inFinder(x, y, modules - 7, 0) || inFinder(x, y, 0, modules - 7)) return true;
    if (x === 6 || y === 6) return (x + y) % 2 === 0;
    return ((x * 31 + y * 17 + x * y) % 7) < 3;
  };
  let rects = '';
  for (let y = 0; y < modules; y += 1) {
    for (let x = 0; x < modules; x += 1) {
      if (dark(x, y)) {
        rects += `<rect x="${(x + quietZone) * unit}" y="${(y + quietZone) * unit}" width="${unit}" height="${unit}"/>`;
      }
    }
  }
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="${side}" height="${side}" ` +
    `viewBox="0 0 ${side} ${side}" shape-rendering="crispEdges">` +
    `<rect width="100%" height="100%" fill="#ffffff"/><g fill="#000000">${rects}</g></svg>`
  );
})();

const IMPORT_PICK = {
  files: [
    { name: 'جزوه فیزیک فصل ۳.pdf', sizeBytes: 2_418_212 },
    { name: 'نمونه‌سوال شیمی درس ۲ - نوبت دوم.docx', sizeBytes: 901_120 },
    {
      name: 'اسکن.jpg',
      sizeBytes: 3_102_994,
      suggestion: { subject: 'زیست‌شناسی', chapter: 1, kind: 'جزوه', source: 'content', subjectConfidence: 'medium' },
    },
    {
      name: 'IMG_20261207_141503.jpg',
      sizeBytes: 4_001_024,
      suggestion: { subject: 'علوم تجربی', lesson: 4, kind: 'کاربرگ', source: 'content', subjectConfidence: 'low' },
    },
    {
      name: 'خلاصه‌ی تاریخ.pdf',
      sizeBytes: 514_240,
      suggestion: { subject: 'تاریخ', source: 'content', subjectConfidence: 'high' },
    },
    { name: 'کاربرگ علوم تجربی درس ۴.txt', sizeBytes: 6_144, sha256: SAMPLE_FILES[3].sha256 },
    { name: 'کاربرگ ریاضی فصل ۲.pdf', sizeBytes: 12_288, unreadable: true },
    { name: 'فایل بدون درس و نوع.mp4', sizeBytes: 50_331_648 },
  ] satisfies ScriptedFile[],
};

// More new files than fit into the review dialog at once.
const MANY_IMPORT = {
  files: Array.from({ length: 22 }, (_, n) => ({
    name: `${KIND_NOUNS[n % KIND_NOUNS.length][0]} ${SUBJECTS[n % SUBJECTS.length]} فصل ${persianDigits((n % 5) + 1)}${EXTENSIONS[n % EXTENSIONS.length]}`,
    sizeBytes: 100_000 + n * 51_000,
  })),
} satisfies ScriptedPick;

const PACKAGE_FILES = [
  file(401, 'جزوه عربی درس ۵.pdf', { importedAt: '2026-12-12T19:00:00' }),
  file(402, 'کاربرگ دینی درس ۲.pdf', { importedAt: '2026-12-12T19:00:00' }),
  file(403, 'اسکن 0021.jpg', { importedAt: '2026-12-12T19:00:00' }),
];

const PACKAGE_IMPORT: ImportReport = {
  imported: [
    { fileId: 401, subject: 'عربی', chapter: null, lesson: 5, kind: 'جزوه', tags: [], subjectConfidence: null, source: null },
    { fileId: 402, subject: 'دینی', chapter: null, lesson: 2, kind: 'کاربرگ', tags: [], subjectConfidence: null, source: null },
    { fileId: 403, subject: null, chapter: null, lesson: null, kind: null, tags: [], subjectConfidence: null, source: null },
  ],
  skipped: [{ name: 'جزوه فیزیک فصل ۲.pdf', duplicateOf: 'جزوه فیزیک فصل ۲.pdf' }],
  failed: ['کاربرگ شیمی.pdf'],
  skippedPaths: ['linked-folder'],
};

const SHARED_PATH = 'C:\\Users\\Example\\Documents\\DarsPack Library';

// --- scenes -------------------------------------------------------------------

// Each scene here leaves out `qrStandIn`; `sceneFor` adds it.
const SCENES: Omit<PreviewScene, 'qrStandIn'>[] = [
  {
    id: 'library',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
  },
  {
    id: 'library-empty',
    libraryPath: SHARED_PATH,
    files: [],
  },
  {
    id: 'library-single',
    libraryPath: SHARED_PATH,
    files: [sampleFiles()[0]],
  },
  {
    id: 'library-large',
    libraryPath: SHARED_PATH,
    files: largeLibrary(130),
  },
  {
    id: 'library-long-text',
    libraryPath:
      'C:\\Users\\Example\\OneDrive - School\\Documents\\سال تحصیلی ۱۴۰۵\\شهر تهران\\دبیرستان نمونه\\درس‌ها\\پایه‌ی یازدهم\\ریاضی و فیزیک\\DarsPack Library',
    files: longTextLibrary(),
  },
  {
    id: 'library-issues',
    libraryPath: 'D:\\درس‌ها\\کتابخانه',
    files: issueLibrary(),
  },
  {
    id: 'library-beta',
    version: '0.2.0-beta.3',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
  },
  {
    id: 'trash',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    trash: TRASH.map((entry) => ({ ...entry })),
  },
  {
    id: 'activity',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    history: HISTORY,
    stats: RICH_STATS,
  },
  {
    id: 'detect-on',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    detect: true,
  },
  {
    id: 'lan-ready',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    lan: { running: false, ...DEFAULT_LAN },
  },
  {
    id: 'lan-on',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    lan: {
      running: true,
      ...DEFAULT_LAN,
      urls: ['http://192.168.1.14:43125', 'http://172.16.0.5:43125'],
      remainingSec: 29 * 60 + 41,
    },
  },
  {
    id: 'lan-ending',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    lan: { running: true, ...DEFAULT_LAN, remainingSec: 47 },
  },
  {
    id: 'lan-unlimited',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    lan: { running: true, ...DEFAULT_LAN, autoStop: false },
  },
  {
    id: 'import',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    pick: IMPORT_PICK,
    // Saving the review goes file by file, so the wait is visible.
    behaviour: { updateFileMeta: { delayMs: 700 } },
  },
  {
    id: 'import-many',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    pick: MANY_IMPORT,
  },
  {
    id: 'package-import',
    libraryPath: SHARED_PATH,
    files: [...sampleFiles(), ...PACKAGE_FILES],
    pick: { files: [{ name: 'darspack-package.zip', sizeBytes: 18_402_112 }] },
    packageImport: PACKAGE_IMPORT,
  },
  {
    id: 'verify-ok',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    pick: { files: [{ name: 'darspack-package.zip', sizeBytes: 18_402_112 }] },
    verify: { ok: true, problems: [] },
  },
  {
    id: 'verify-problems',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    pick: { files: [{ name: 'darspack-package.zip', sizeBytes: 18_402_112 }] },
    verify: VERIFY_PROBLEMS,
  },
  {
    id: 'feedback-queued',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    feedback: {
      savedLocally: true,
      posted: false,
      queued: true,
      message: 'ذخیره شد؛ ارسال آنلاین ناموفق بود و در صف ماند.',
    },
  },
  {
    id: 'feedback-offline',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    feedback: {
      savedLocally: true,
      posted: false,
      queued: false,
      message: 'ذخیره شد؛ ارسال آنلاین تنظیم نشده است.',
    },
  },
  {
    id: 'relocate-ok',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    relocateTo: 'D:\\School\\DarsPack Library',
  },
  {
    id: 'restore-ok',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    restores: true,
  },
  {
    id: 'slow',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    trash: TRASH.map((entry) => ({ ...entry })),
    lan: { running: false, ...DEFAULT_LAN },
    behaviour: {
      openLibrary: { delayMs: 1500 },
      listTrash: { delayMs: 1200 },
      getStats: { delayMs: 1200 },
      getHistory: { delayMs: 1200 },
      updateFileMeta: { delayMs: 900 },
      deleteFiles: { delayMs: 900 },
      restoreTrash: { delayMs: 900 },
      purgeTrash: { delayMs: 900 },
      emptyTrash: { delayMs: 900 },
      submitFeedback: { delayMs: 900 },
      lanStatus: { delayMs: 1000 },
      lanStart: { delayMs: 1500 },
    },
  },
  {
    id: 'seed-slow',
    libraryPath: SHARED_PATH,
    files: [],
    behaviour: { seedSampleLibrary: { delayMs: 1500 } },
  },
  {
    id: 'seed-refused',
    libraryPath: SHARED_PATH,
    files: [],
    behaviour: { seedSampleLibrary: { error: REFUSED } },
  },
  {
    id: 'broken',
    libraryPath: SHARED_PATH,
    behaviour: { openLibrary: { delayMs: 800, error: LIBRARY_REFUSED } },
  },
  {
    id: 'flaky',
    libraryPath: SHARED_PATH,
    files: sampleFiles(),
    trash: TRASH.map((entry) => ({ ...entry })),
    lan: { running: false, ...DEFAULT_LAN },
    behaviour: {
      seedSampleLibrary: { error: REFUSED },
      updateFileMeta: { error: REFUSED },
      deleteFiles: { error: REFUSED },
      restoreTrash: { error: REFUSED },
      purgeTrash: { error: REFUSED },
      emptyTrash: { error: REFUSED },
      importPickedFiles: { error: REFUSED },
      importPackagePicked: { error: REFUSED },
      exportPackage: { error: REFUSED },
      verifyPackagePicked: { error: REFUSED },
      exportBackup: { error: REFUSED },
      setDetectFromContent: { error: REFUSED },
      lanStart: { error: LAN_REFUSED },
      submitFeedback: { error: REFUSED },
      relocateLibrary: { error: REFUSED },
      switchLibrary: { error: REFUSED },
      pickLibraryFolder: { error: REFUSED },
    },
  },
];

/** The scene named in `/?preview=<id>`. */
export function sceneFor(id: string): PreviewScene {
  const scene = SCENES.find((s) => s.id === id);
  if (!scene) throw new Error(`unknown preview scene: ${id}`);
  return { ...scene, qrStandIn: QR_STAND_IN };
}
