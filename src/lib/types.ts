// Domain types mirroring the Rust command payloads
// (`src-tauri/src/core/library.rs`, `commands.rs`).
//
// These are the contract between the webview and the core: when a Rust
// struct changes, its mirror here changes in the same commit, and the
// strict typecheck in CI fails if a call site falls behind.

export type FileKind = 'جزوه' | 'نمونه‌سوال' | 'کاربرگ' | 'تکلیف' | 'سایر';

export type ViewId = 'library' | 'unclassified' | 'trash' | 'settings' | 'stats' | 'history';

export type LibraryStats = {
  fileCount: number;
  totalBytes: number;
  dedupBytesSaved: number;
  unclassifiedCount: number;
  perSubject: [string, number][];
  perKind: [string, number][];
};

export type ActivityEntry = {
  id: number;
  ts: string;
  action: string;
  detail: string;
};

export type FeedbackPayload = {
  app: string;
  version: string;
  rating: number | null;
  category: string;
  message: string;
  contact: string;
  sentAt: string;
};

export type FeedbackResult = {
  savedLocally: boolean;
  posted: boolean;
  queued: boolean;
  message: string;
};

export type SortKey = 'recent' | 'name' | 'size' | 'subject';

export type ModeSetting = 'dark' | 'light' | 'system';

/** Duplicate/conflict flags computed by the Rust core (dedup.rs). */
export type FileIssue = {
  duplicateIds: number[];
  conflictIds: number[];
  sameContentDifferentName: boolean;
};

export type LibraryFile = {
  id: number;
  originalName: string;
  storedName: string;
  sizeBytes: number;
  sha256: string;
  importedAt: string;
  subjectId: number | null;
  subjectName: string | null;
  chapter: number | null;
  lesson: number | null;
  schoolYear: string | null;
  kind: FileKind | null;
  note: string;
  tags: string[];
  available: boolean;
  issue: FileIssue;
};

export type SubjectCount = {
  id: number;
  name: string;
  count: number;
};

export type LibrarySummary = {
  libraryPath: string;
  total: number;
  unclassified: number;
  subjects: SubjectCount[];
  dupWastedBytes: number;
};

export type TrashEntry = {
  trashName: string;
  storedName: string;
  originalName: string;
  subjectName: string | null;
  kind: FileKind | null;
  sizeBytes: number;
  deletedAt: string | null;
};

/** MCP setup texts resolved for this machine (`mcp_setup_info`). */
export type McpSetupInfo = {
  available: boolean;
  note: string;
  serverPath: string;
  libraryPath: string;
  commandLine: string;
  selftestLine: string;
  opencodeAddLine: string;
  claudeAddLine: string;
  prompt: string;
  mcpConfigJson: string;
  opencodeConfigJson: string;
};

export type LanInfo = {
  running: boolean;
  pin: string;
  port: number;
  urls: string[];
  qrSvg: string;
  /** Whether the 30-minute auto-stop is armed for this session. */
  autoStop: boolean;
  /** Unix seconds when sharing auto-stops; null while off or unarmed. */
  expiresAt: number | null;
};

export type AppInfo = {
  version: string;
  libraryPath: string;
  platform: string;
};

/** One imported file's pre-fill suggestions (classification review). */
export type ImportSuggestion = {
  fileId: number;
  subject: string | null;
  chapter: number | null;
  lesson: number | null;
  kind: FileKind | null;
  tags: string[];
  subjectConfidence: string | null;
  source: string | null;
};

export type ExportInfo = {
  path: string;
  count: number;
  manifestSha256: string;
  missing: string[];
  missingCount: number;
};

export type VerifyReport = {
  ok: boolean;
  problems: string[];
};

export type SkippedDuplicate = {
  name: string;
  duplicateOf: string;
};

/** One item a batch operation could not complete. */
export type BatchFailure = {
  name: string;
  message: string;
};

/**
 * Partial-success result of a batch operation: how many items
 * completed, plus one entry per failed item. A rejected promise is
 * reserved for failures before anything changed.
 */
export type BatchOutcome = {
  done: number;
  failed: BatchFailure[];
};

export type ImportReport = {
  imported: ImportSuggestion[];
  skipped: SkippedDuplicate[];
  failed: string[];
  /** Input paths that produced no file (symlinked folders, missing paths). */
  skippedPaths: string[];
};

/** Full-replace metadata edit payload for `update_file_meta`. */
export type UpdateFileMetaPayload = {
  fileId: number;
  subjectName: string;
  chapter: number | null;
  lesson: number | null;
  kind: FileKind | null;
  schoolYear: string | null;
  note: string;
  tags: string[];
};
