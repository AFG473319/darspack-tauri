// DarsPack Tauri — app shell.
//
// Holds the library snapshot (summary + files from Rust), UI preferences
// (persisted locally), navigation, the detail inspector and toasts.
// Theme tokens are written onto CSS custom properties so family/mode
// switches crossfade through ordinary CSS transitions.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, MotionConfig, motion } from 'motion/react';
import Sidebar from './components/Sidebar';
import TitleBar from './components/TitleBar';
import LibraryScreen from './components/LibraryScreen';
import EmptyState from './components/EmptyState';
import TrashScreen from './components/TrashScreen';
import SettingsScreen from './components/SettingsScreen';
import ImportReviewModal, { type ImportReviewItem } from './components/ImportReviewModal';
import BulkEditModal, { type BulkFields } from './components/BulkEditModal';
import PackageModal from './components/PackageModal';
import VerifyModal from './components/VerifyModal';
import ShareModal from './components/ShareModal';
import LanBanner from './components/LanBanner';
import StatsScreen from './components/StatsScreen';
import HistoryScreen from './components/HistoryScreen';
import HelpModal from './components/HelpModal';
import FeedbackModal from './components/FeedbackModal';
import Icon from './components/Icon';
import { ThemeContext, type ThemeContextValue } from './lib/theme-context';
import { KIND_COLORS, tokensFor, type FamilyId, type PaletteMode } from './theme';
import { stringsFor, type Lang, type Strings } from './i18n';
import * as api from './lib/api';
import { currentSchoolYear, formatCount } from './lib/format';
import { summarizeBatchFailures, summarizeExportMissing } from './lib/batch';
import {
  applyBulkPatch,
  runSequentially,
  unappliedIds,
  type SaveFailure,
} from './lib/sequential-save';
import {
  importReportIsEmpty,
  normalizeImportReport,
  reviewItemsFromList,
} from './lib/import-report';
import { anyModalOpen, loadBlockForView, tryRefresh } from './lib/operations';
import { shortcutForEvent } from './lib/shortcuts';
import { hasBlockingKeyLayer } from './lib/key-layers';
import { detailNavigationAllowed } from './lib/detail-guard';
import type {
  BatchOutcome,
  ImportReport,
  ActivityEntry,
  LanInfo,
  LibraryFile,
  LibraryStats,
  LibrarySummary,
  ModeSetting,
  SkippedDuplicate,
  SortKey,
  TrashEntry,
  UpdateFileMetaPayload,
  VerifyReport,
  ViewId,
} from './lib/types';

function loadPref(key: string, fallback: string): string {
  try {
    const v = localStorage.getItem(key);
    return v == null ? fallback : v;
  } catch {
    return fallback;
  }
}

function savePref(key: string, value: string | number): void {
  try {
    localStorage.setItem(key, String(value));
  } catch {
    // storage unavailable (rare) — preference just won't persist
  }
}

function kebab(name: string): string {
  return name.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
}

function errMsg(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** Field-by-field equality for polled LAN status, urls included. */
function sameLanInfo(a: LanInfo, b: LanInfo): boolean {
  return (
    a.running === b.running &&
    a.pin === b.pin &&
    a.port === b.port &&
    a.autoStop === b.autoStop &&
    a.expiresAt === b.expiresAt &&
    a.qrSvg === b.qrSvg &&
    a.urls.length === b.urls.length &&
    a.urls.every((url, i) => url === b.urls[i])
  );
}

/** Split a library path into the quiet parent and the folder name that
 * identifies it in the top bar. */
function splitPath(full: string): { parent: string; name: string } {
  const trimmed = full.replace(/[/\\]+$/, '');
  const cut = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  if (cut < 0) return { parent: '', name: trimmed };
  return { parent: trimmed.slice(0, cut + 1), name: trimmed.slice(cut + 1) };
}

function SkeletonList() {
  return (
    <div className="screen-pad" aria-hidden="true">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <div key={i} className="skeleton-row" style={{ animationDelay: `${i * 0.08}s` }} />
      ))}
    </div>
  );
}

type Toast = { id: number; message: string; kind: 'ok' | 'error' };

export default function App() {
  const [lang, setLang] = useState<Lang>(() => loadPref('dp-lang', 'fa') as Lang);
  const [family, setFamily] = useState<FamilyId>(
    () => loadPref('dp-family', 'classic') as FamilyId,
  );
  const [mode, setMode] = useState<ModeSetting>(
    () => loadPref('dp-mode', 'dark') as ModeSetting,
  );
  const [fontSize, setFontSize] = useState<number>(() => {
    const n = Number(loadPref('dp-font-size', '15'));
    return Number.isFinite(n) ? n : 15;
  });
  const [systemDark, setSystemDark] = useState<boolean>(
    () => window.matchMedia('(prefers-color-scheme: dark)').matches,
  );

  const [view, setView] = useState<ViewId>('library');
  const [libraryResetKey, setLibraryResetKey] = useState(0);
  const [focusSearchRequest, setFocusSearchRequest] = useState(false);
  const [files, setFiles] = useState<LibraryFile[]>([]);
  const [summary, setSummary] = useState<LibrarySummary | null>(null);
  const [version, setVersion] = useState('');
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [seeding, setSeeding] = useState(false);
  const [detailId, setDetailId] = useState<number | null>(null);
  const [trashEntries, setTrashEntries] = useState<TrashEntry[] | null>(null);
  const [trashError, setTrashError] = useState('');
  const [nativeDragging, setNativeDragging] = useState(false);
  const [trashTick, setTrashTick] = useState(0);
  const [importState, setImportState] = useState<{
    items: ImportReviewItem[];
    skipped: SkippedDuplicate[];
    skippedPaths: string[];
    failed: string[];
    missingCount: number;
  } | null>(null);
  const importStateRef = useRef(importState);
  useEffect(() => {
    importStateRef.current = importState;
  }, [importState]);
  // One package/import operation at a time; the ref mirrors the state
  // so guards see the current value inside long-running handlers.
  const [operationBusy, setOperationBusy] = useState(false);
  const operationBusyRef = useRef(false);
  const [bulkIds, setBulkIds] = useState<number[] | null>(null);
  const [packageOpen, setPackageOpen] = useState(false);
  const [verifyReport, setVerifyReport] = useState<VerifyReport | null>(null);
  const [shareOpen, setShareOpen] = useState(false);
  const [detect, setDetect] = useState(false);
  const [sortKey, setSortKey] = useState<SortKey>('recent');
  const [stats, setStats] = useState<LibraryStats | null>(null);
  const [statsError, setStatsError] = useState('');
  const [history, setHistory] = useState<ActivityEntry[] | null>(null);
  const [historyError, setHistoryError] = useState('');
  const [extrasTick, setExtrasTick] = useState(0);
  const [helpOpen, setHelpOpen] = useState(false);
  const [feedbackOpen, setFeedbackOpen] = useState(false);
  const [toasts, setToasts] = useState<Toast[]>([]);
  // LAN sharing status lives in the shell so the "sharing is on" banner
  // stays visible (and countable) no matter which screen is showing.
  const [lanInfo, setLanInfo] = useState<LanInfo | null>(null);
  const [lanBusy, setLanBusy] = useState(false);

  const t: Strings = useMemo(() => stringsFor(lang), [lang]);
  const fa = lang === 'fa';
  const effectiveMode: PaletteMode =
    mode === 'system' ? (systemDark ? 'dark' : 'light') : mode;
  const tokens = useMemo(
    () => tokensFor(family, effectiveMode),
    [family, effectiveMode],
  );
  const kindColors = KIND_COLORS[effectiveMode] ?? KIND_COLORS.dark;

  const pushToast = useCallback((message: string, kind: 'ok' | 'error' = 'ok'): void => {
    const id = Date.now() + Math.random();
    setToasts((prev) => [...prev, { id, message, kind }]);
    setTimeout(() => {
      setToasts((prev) => prev.filter((toast) => toast.id !== id));
    }, 3600);
  }, []);

  const boot = useCallback(async (): Promise<void> => {
    setLoading(true);
    setError('');
    try {
      const [sum, info, list] = await Promise.all([
        api.openLibrary(),
        api.appInfo(),
        api.listFiles(),
      ]);
      setSummary(sum);
      setVersion(info.version ?? '');
      setFiles(list);
    } catch (e) {
      setError(errMsg(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void boot();
  }, [boot]);

  useEffect(() => {
    let cancelled = false;
    api
      .getDetectFromContent()
      .then((v) => {
        if (!cancelled) setDetect(v);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  // Bumped by every user start/stop action. A poll that began before
  // the bump carries an older snapshot and is dropped on arrival, so
  // a slow poll cannot resurrect sharing after the user stopped it.
  const lanActionSeqRef = useRef(0);
  const lanPollInFlightRef = useRef(false);
  const lanPollQueuedRef = useRef(false);
  const lanPollFailuresRef = useRef(0);

  const refreshLan = useCallback(async (): Promise<void> => {
    if (lanPollInFlightRef.current) {
      lanPollQueuedRef.current = true;
      return;
    }
    lanPollInFlightRef.current = true;
    try {
      do {
        lanPollQueuedRef.current = false;
        const startedAtAction = lanActionSeqRef.current;
        try {
          const next = await api.lanStatus();
          if (lanActionSeqRef.current !== startedAtAction) continue;
          lanPollFailuresRef.current = 0;
          // Keep the previous object when nothing changed so an unchanged
          // poll does not re-render the whole shell.
          setLanInfo((prev) => (prev && sameLanInfo(prev, next) ? prev : next));
        } catch {
          // A single poll failure is transient; repeated failures hide a
          // banner that may otherwise claim sharing is still running.
          lanPollFailuresRef.current += 1;
          if (lanPollFailuresRef.current >= 3) {
            setLanInfo((prev) => (prev?.running ? { ...prev, running: false } : prev));
          }
        }
      } while (lanPollQueuedRef.current);
    } finally {
      lanPollInFlightRef.current = false;
    }
  }, []);

  useEffect(() => {
    void refreshLan();
    const id = window.setInterval(() => void refreshLan(), 10000);
    return () => window.clearInterval(id);
  }, [refreshLan]);

  const lanRunning = lanInfo?.running ?? false;
  const lanExpiresAt = lanInfo?.expiresAt ?? null;
  const lanAutoStop = lanInfo?.autoStop ?? true;

  const handleLanStop = async (): Promise<void> => {
    lanActionSeqRef.current += 1;
    setLanBusy(true);
    try {
      setLanInfo(await api.lanStop());
      pushToast(t.lanStopped);
      // Refresh now instead of waiting for the next poll tick.
      void refreshLan();
    } catch (e) {
      pushToast(errMsg(e), 'error');
    } finally {
      setLanBusy(false);
    }
  };

  const handleLanInfoChange = useCallback((info: LanInfo): void => {
    lanActionSeqRef.current += 1;
    setLanInfo(info);
  }, []);

  const handleDetectChange = async (value: boolean): Promise<void> => {
    if (operationBusyRef.current) {
      pushToast(t.busyNotice, 'error');
      return;
    }
    setDetect(value);
    try {
      const effective = await api.setDetectFromContent(value);
      setDetect(effective);
    } catch (e) {
      setDetect(!value);
      pushToast(errMsg(e), 'error');
    }
  };

  /** Silent reload after a mutation (no skeleton flash). */
  const refreshData = useCallback(async (): Promise<LibraryFile[]> => {
    const [sum, list] = await Promise.all([api.openLibrary(), api.listFiles()]);
    setSummary(sum);
    setFiles(list);
    return list;
  }, []);

  /**
   * Drop every value tied to the current library folder. Statistics,
   * history, the search text and the open detail record all belong
   * to the folder being left.
   */
  const clearLibraryScopedState = useCallback((): void => {
    setSummary(null);
    setFiles([]);
    setStats(null);
    setStatsError('');
    setHistory(null);
    setHistoryError('');
    setLibraryResetKey((n) => n + 1);
    setDetailId(null);
    setTrashEntries(null);
    setTrashError('');
    setError('');
  }, []);

  // Persist preferences.
  useEffect(() => savePref('dp-lang', lang), [lang]);
  useEffect(() => savePref('dp-family', family), [family]);
  useEffect(() => savePref('dp-mode', mode), [mode]);
  useEffect(() => savePref('dp-font-size', fontSize), [fontSize]);

  // Language direction.
  useEffect(() => {
    document.documentElement.lang = lang;
    document.documentElement.dir = fa ? 'rtl' : 'ltr';
    document.title = fa ? 'درس‌پک | DarsPack' : 'DarsPack | درس‌پک';
  }, [lang, fa]);

  // Theme tokens + font size onto :root.
  useEffect(() => {
    const root = document.documentElement;
    for (const [key, value] of Object.entries(tokens)) {
      root.style.setProperty(`--${kebab(key)}`, value);
    }
    root.style.fontSize = `${fontSize}px`;
    root.dataset.family = family;
    root.dataset.mode = effectiveMode;
  }, [tokens, fontSize, family, effectiveMode]);

  // Track the system light/dark preference while mode === 'system'.
  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = (e: MediaQueryListEvent): void => setSystemDark(e.matches);
    setSystemDark(mq.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  // Trash loads every time its screen is visited.
  useEffect(() => {
    if (view !== 'trash') return undefined;
    let cancelled = false;
    setTrashEntries(null);
    setTrashError('');
    api
      .listTrash()
      .then((entries) => {
        if (!cancelled) {
          setTrashEntries(entries);
          setTrashError('');
        }
      })
      .catch((e: unknown) => {
        if (!cancelled) setTrashError(errMsg(e));
      });
    return () => {
      cancelled = true;
    };
  }, [view, trashTick]);

  const beginOperation = useCallback((): boolean => {
    if (operationBusyRef.current) {
      pushToast(t.busyNotice, 'error');
      return false;
    }
    operationBusyRef.current = true;
    setOperationBusy(true);
    return true;
  }, [pushToast, t]);

  const endOperation = useCallback((): void => {
    operationBusyRef.current = false;
    setOperationBusy(false);
  }, []);

  /**
   * True (with a localized notice) when a dialog is already open and
   * the caller must not start another mutating action. The review
   * dialog has its own notice; every other dialog shares one.
   */
  const refuseIfModalOpen = useCallback((): boolean => {
    if (importStateRef.current) {
      pushToast(t.reviewOpenNotice, 'error');
      return true;
    }
    if (
      anyModalOpen({
        bulkOpen: bulkIds != null,
        packageOpen,
        verifyOpen: verifyReport != null,
        shareOpen,
        reviewOpen: false,
        helpOpen,
        feedbackOpen,
      })
    ) {
      pushToast(t.modalOpenNotice, 'error');
      return true;
    }
    return false;
  }, [bulkIds, feedbackOpen, helpOpen, packageOpen, pushToast, shareOpen, t, verifyReport]);

  /** Open a dialog only when no operation is running. */
  const openDialogGuarded = (open: () => void): void => {
    if (operationBusyRef.current) {
      pushToast(t.busyNotice, 'error');
      return;
    }
    open();
  };

  const handleSeed = async (): Promise<void> => {
    if (!beginOperation()) return;
    setSeeding(true);
    try {
      await api.seedSampleLibrary();
      const refreshed = await tryRefresh(refreshData);
      if (!refreshed.ok) pushToast(refreshed.message, 'error');
      pushToast(t.seedDone);
    } catch (e) {
      pushToast(e instanceof Error ? e.message : String(e), 'error');
    } finally {
      setSeeding(false);
      endOperation();
    }
  };

  const handleSaveMeta = async (
    payload: UpdateFileMetaPayload,
  ): Promise<LibraryFile> => {
    if (!beginOperation()) throw new Error(t.busyNotice);
    try {
      const updated = await api.updateFileMeta(payload);
      setFiles((prev) =>
        prev.map((f) => (f.id === updated.id ? { ...f, ...updated } : f)),
      );
      api
        .openLibrary()
        .then(setSummary)
        .catch(() => undefined);
      pushToast(t.saved);
      return updated;
    } finally {
      endOperation();
    }
  };

  const openReviewForReport = useCallback(
    async (rawReport: ImportReport): Promise<boolean> => {
      const report = normalizeImportReport(rawReport);
      // A failed refresh is reported on its own and never hides the
      // report: the review still opens with skipped and failed intact.
      const refreshed = await tryRefresh(refreshData);
      if (!refreshed.ok) pushToast(refreshed.message, 'error');
      if (importReportIsEmpty(report)) {
        return false;
      }
      // A review that is already open is never replaced by a new import.
      if (importStateRef.current) return false;
      const list = refreshed.ok ? refreshed.value : [];
      const { items, missingCount } = reviewItemsFromList(list, report);
      if (refreshed.ok && missingCount > 0) {
        pushToast(`${formatCount(missingCount, fa)} ${t.importedNotShown}`, 'error');
      }
      setView('library');
      setImportState({
        items,
        skipped: report.skipped,
        skippedPaths: report.skippedPaths,
        failed: report.failed,
        missingCount,
      });
      return true;
    },
    [refreshData, pushToast, t, fa],
  );

  const handleDropPaths = useCallback(
    async (paths: string[]): Promise<void> => {
      if (paths.length === 0) return;
      if (refuseIfModalOpen()) return;
      if (!beginOperation()) return;
      try {
        const report = await api.importPaths(paths);
        const opened = await openReviewForReport(report);
        if (!opened && !importStateRef.current) pushToast(t.noResults, 'error');
      } catch (e) {
        pushToast(errMsg(e), 'error');
      } finally {
        endOperation();
      }
    },
    [beginOperation, endOperation, openReviewForReport, pushToast, refuseIfModalOpen, t],
  );

  // File drops arrive as paths from the webview event, not as File
  // objects with a path property.
  useEffect(() => {
    if (!api.IS_TAURI) return undefined;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    api
      .onNativeDragDrop({
        onActiveChange: (active) => {
          if (!cancelled) setNativeDragging(active);
        },
        onDrop: (paths) => {
          void handleDropPaths(paths);
        },
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch((e: unknown) => {
        if (!cancelled) pushToast(errMsg(e), 'error');
      });
    return () => {
      cancelled = true;
      unlisten?.();
      setNativeDragging(false);
    };
  }, [handleDropPaths, pushToast]);

  const handleImport = useCallback(
    async (mode: 'files' | 'folder'): Promise<void> => {
      if (refuseIfModalOpen()) return;
      if (!beginOperation()) return;
      try {
        const report = await api.importPickedFiles(mode, currentSchoolYear());
        if (!report) return;
        const opened = await openReviewForReport(report);
        if (!opened && !importStateRef.current) pushToast(t.noResults, 'error');
      } catch (e) {
        pushToast(errMsg(e), 'error');
      } finally {
        endOperation();
      }
    },
    [beginOperation, endOperation, openReviewForReport, pushToast, refuseIfModalOpen, t],
  );

  const handleSaveAllImport = async (
    payloads: UpdateFileMetaPayload[],
  ): Promise<SaveFailure[]> => {
    if (payloads.length === 0) {
      setImportState(null);
      const refreshed = await tryRefresh(refreshData);
      if (!refreshed.ok) pushToast(refreshed.message, 'error');
      return [];
    }
    const failures = await runSequentially(
      payloads.map((payload) => {
        const file = files.find((f) => f.id === payload.fileId);
        return {
          id: payload.fileId,
          name: file?.originalName ?? `#${payload.fileId}`,
          run: () => api.updateFileMeta(payload),
        };
      }),
    );
    // The refresh outcome never replaces the save outcome: failures
    // keep the review open on the failed items either way.
    const refreshed = await tryRefresh(refreshData);
    if (!refreshed.ok) pushToast(refreshed.message, 'error');
    if (failures.length === 0) {
      setImportState(null);
      pushToast(t.saved);
    } else {
      const failedIds = new Set(failures.map((failure) => failure.id));
      setImportState((prev) =>
        prev ? { ...prev, items: prev.items.filter((item) => failedIds.has(item.file.id)) } : prev,
      );
    }
    return failures;
  };

  const handleOpenFile = async (file: LibraryFile): Promise<void> => {
    try {
      await api.openFile(file.id);
    } catch (e) {
      let extension: string | null = null;
      try {
        const parsed = JSON.parse(errMsg(e)) as { code?: string; extension?: string };
        if (parsed.code === 'confirm_open_required' && parsed.extension) {
          extension = parsed.extension;
        }
      } catch {
        extension = null;
      }
      if (!extension) {
        pushToast(errMsg(e), 'error');
        return;
      }
      if (window.confirm(`${t.openExecutableConfirm} (${extension})`)) {
        try {
          await api.openFile(file.id, true);
        } catch (retryError) {
          pushToast(errMsg(retryError), 'error');
        }
      }
    }
  };

  const handleDeleteFiles = async (ids: number[]): Promise<boolean> => {
    if (!beginOperation()) return false;
    let ok = true;
    let outcome: BatchOutcome | null = null;
    try {
      try {
        outcome = await api.deleteFiles(ids);
        if (outcome.failed.length > 0) {
          ok = false;
        } else {
          setDetailId((prev) => (prev != null && ids.includes(prev) ? null : prev));
        }
      } catch (e) {
        ok = false;
        pushToast(errMsg(e), 'error');
      }
      // A batch delete can partly succeed before failing, so the list is
      // refreshed either way; a failed refresh also counts as failure.
      try {
        await refreshData();
      } catch (e) {
        ok = false;
        pushToast(errMsg(e), 'error');
      }
      if (ok) pushToast(t.movedToTrash);
      else if (outcome && outcome.failed.length > 0)
        pushToast(summarizeBatchFailures(outcome.failed, t.failedTitle, fa), 'error');
      return ok;
    } finally {
      endOperation();
    }
  };

  const handleBulkApply = async (fields: BulkFields): Promise<SaveFailure[]> => {
    if (!bulkIds) return [];
    const ids = [...bulkIds];
    // One snapshot per batch, taken at apply time: each payload
    // merges only the patched fields into that record, so untouched
    // fields (note and tags in particular) keep the values current
    // when the batch starts, not the ones from when the dialog
    // opened. After a partial failure the dialog keeps only the
    // unapplied ids, so a retry resends just those.
    const failures = await applyBulkPatch(
      ids,
      fields,
      () => api.listFiles(),
      (payload) => api.updateFileMeta(payload),
      (id) => files.find((f) => f.id === id)?.originalName ?? `#${id}`,
    );
    const refreshed = await tryRefresh(refreshData);
    if (!refreshed.ok) pushToast(refreshed.message, 'error');
    if (failures.length === 0) {
      setBulkIds(null);
      pushToast(t.saved);
    } else {
      setBulkIds(unappliedIds(ids, failures));
    }
    return failures;
  };

  const handleRestoreTrash = async (
    names: string[],
  ): Promise<BatchOutcome | null> => {
    if (!beginOperation()) return null;
    let ok = true;
    let outcome: BatchOutcome | null = null;
    try {
      try {
        outcome = await api.restoreTrash(names);
        if (outcome.failed.length > 0) ok = false;
      } catch (e) {
        ok = false;
        pushToast(errMsg(e), 'error');
      }
      // Refresh even after a failure so a partly applied restore shows.
      try {
        await refreshData();
      } catch (e) {
        ok = false;
        pushToast(errMsg(e), 'error');
      }
      setTrashTick((n) => n + 1);
      if (ok) pushToast(t.restoredFromTrash);
      else if (outcome && outcome.failed.length > 0)
        pushToast(summarizeBatchFailures(outcome.failed, t.failedTitle, fa), 'error');
      return outcome;
    } finally {
      endOperation();
    }
  };

  const handlePurgeTrash = async (
    names: string[],
  ): Promise<BatchOutcome | null> => {
    if (!beginOperation()) return null;
    let ok = true;
    let outcome: BatchOutcome | null = null;
    try {
      try {
        outcome = await api.purgeTrash(names);
        if (outcome.failed.length > 0) ok = false;
      } catch (e) {
        ok = false;
        pushToast(errMsg(e), 'error');
      }
      setTrashTick((n) => n + 1);
      if (ok) pushToast(t.purgedFromTrash);
      else if (outcome && outcome.failed.length > 0)
        pushToast(summarizeBatchFailures(outcome.failed, t.failedTitle, fa), 'error');
      return outcome;
    } finally {
      endOperation();
    }
  };

  const handleEmptyTrash = async (): Promise<BatchOutcome | null> => {
    if (!beginOperation()) return null;
    let ok = true;
    let outcome: BatchOutcome | null = null;
    try {
      try {
        outcome = await api.emptyTrash();
        if (outcome.failed.length > 0) ok = false;
      } catch (e) {
        ok = false;
        pushToast(errMsg(e), 'error');
      }
      setTrashTick((n) => n + 1);
      if (ok) pushToast(t.trashEmptied);
      else if (outcome && outcome.failed.length > 0)
        pushToast(summarizeBatchFailures(outcome.failed, t.failedTitle, fa), 'error');
      return outcome;
    } finally {
      endOperation();
    }
  };

  const handleExportPackage = async (ids: number[]): Promise<boolean> => {
    if (!beginOperation()) return false;
    try {
      const info = await api.exportPackage(ids);
      // A cancelled save dialog leaves the caller's dialog open and
      // its checklist intact; only a written package closes it.
      if (!info) return false;
      const partial = info.missingCount > 0;
      const missing = partial
        ? ` · ${summarizeExportMissing(info.missing, info.missingCount, t.exportMissingTitle, t.exportMissingMore, fa)}`
        : '';
      pushToast(
        `${t.saved} · ${formatCount(info.count, fa)} · ${info.manifestSha256.slice(0, 12)}…${missing}`,
        partial ? 'error' : 'ok',
      );
      return true;
    } catch (e) {
      pushToast(errMsg(e), 'error');
      return false;
    } finally {
      endOperation();
    }
  };

  const handleVerifyPackage = async (): Promise<void> => {
    if (!beginOperation()) return;
    try {
      const report = await api.verifyPackagePicked();
      if (report) setVerifyReport(report);
    } catch (e) {
      pushToast(errMsg(e), 'error');
    } finally {
      endOperation();
    }
  };

  const handleImportPackage = async (): Promise<void> => {
    if (refuseIfModalOpen()) return;
    if (!beginOperation()) return;
    try {
      const report = await api.importPackagePicked();
      if (!report) return;
      const opened = await openReviewForReport(report);
      if (!opened && !importStateRef.current) pushToast(t.noResults, 'error');
    } catch (e) {
      pushToast(errMsg(e), 'error');
    } finally {
      endOperation();
    }
  };

  const handleExportBackup = async (): Promise<void> => {
    if (!beginOperation()) return;
    try {
      const info = await api.exportBackup();
      if (info) {
        const partial = info.missingCount > 0;
        const missing = partial
          ? ` · ${summarizeExportMissing(info.missing, info.missingCount, t.exportMissingTitle, t.exportMissingMore, fa)}`
          : '';
        pushToast(
          `${t.saved} · ${formatCount(info.count, fa)}${missing}`,
          partial ? 'error' : 'ok',
        );
      }
    } catch (e) {
      pushToast(errMsg(e), 'error');
    } finally {
      endOperation();
    }
  };

  const handleRestoreBackup = async (): Promise<void> => {
    if (!beginOperation()) return;
    try {
      const summary = await api.restoreBackup();
      if (summary) {
        // The restored library is a different folder: drop every value
        // that described the library being replaced before loading.
        clearLibraryScopedState();
        const refreshed = await tryRefresh(refreshData);
        if (!refreshed.ok) pushToast(refreshed.message, 'error');
        setTrashTick((n) => n + 1);
        setView('library');
        pushToast(t.restoreBackupDone);
      }
    } catch (e) {
      pushToast(errMsg(e), 'error');
    } finally {
      endOperation();
    }
  };

  const detailFile: LibraryFile | null =
    detailId != null ? files.find((f) => f.id === detailId) ?? null : null;
  const isLibraryView = view === 'library' || view === 'unclassified';

  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.defaultPrevented) return;
      // Matched by physical key (`code`) so the shortcuts work under
      // any keyboard layout, not only the Latin one.
      const action = shortcutForEvent(e);
      if (!action) return;
      const modalOpen = anyModalOpen({
        bulkOpen: bulkIds != null,
        packageOpen,
        verifyOpen: verifyReport != null,
        shareOpen,
        reviewOpen: importState != null,
        helpOpen,
        feedbackOpen,
      });
      if (action === 'escape') {
        // Escape is handled by the layer stack (topmost detail pane,
        // dialog, menu, dropdown or suggestion panel answers it).
        return;
      }
      const blockingLayer = hasBlockingKeyLayer();
      const target = e.target instanceof HTMLElement ? e.target : null;
      const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      const isEditable = (el: HTMLElement | null): boolean =>
        el != null &&
        (el.tagName === 'INPUT' ||
          el.tagName === 'TEXTAREA' ||
          el.tagName === 'SELECT' ||
          el.isContentEditable);
      // Help and refresh stay available while typing, but never while a
      // dialog, menu, dropdown or suggestion layer is open. Other action
      // shortcuts also stay off while typing.
      if (action === 'help' || action === 'refresh') {
        if (modalOpen || blockingLayer) return;
      } else if (isEditable(target) || isEditable(active) || modalOpen || blockingLayer) {
        return;
      }
      switch (action) {
        case 'help':
          e.preventDefault();
          if (operationBusyRef.current) {
            pushToast(t.busyNotice, 'error');
            return;
          }
          setHelpOpen(true);
          return;
        case 'refresh':
          e.preventDefault();
          // A reload while an import or another mutating operation runs
          // would race it: the operation's own refresh is the one that
          // reports its outcome.
          if (operationBusyRef.current) {
            pushToast(t.busyNotice, 'error');
            return;
          }
          void boot();
          return;
        case 'search':
          e.preventDefault();
          setView('library');
          setFocusSearchRequest(true);
          return;
        case 'addFiles':
          e.preventDefault();
          void handleImport('files');
          return;
        case 'editDetails':
          if (detailFile) {
            e.preventDefault();
            if (operationBusyRef.current) {
              pushToast(t.busyNotice, 'error');
              return;
            }
            setBulkIds([detailFile.id]);
          }
          return;
        default:
          return;
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [
    boot,
    bulkIds,
    detailFile,
    feedbackOpen,
    handleImport,
    helpOpen,
    importState,
    packageOpen,
    pushToast,
    shareOpen,
    t,
    verifyReport,
  ]);

  // Stats and history load only on their own views; entering either
  // view changes `view` (and therefore this callback), which reloads.
  const loadExtras = useCallback(async (): Promise<void> => {
    try {
      if (view === 'stats') {
        setStats(await api.getStats());
        setStatsError('');
      } else if (view === 'history') {
        setHistory(await api.getHistory());
        setHistoryError('');
      }
    } catch (e) {
      // Surfaced inline by the screens (with retry); any older data
      // stays visible only with the stale-data notice beside it.
      if (view === 'stats') setStatsError(errMsg(e));
      else if (view === 'history') setHistoryError(errMsg(e));
    }
  }, [view]);

  useEffect(() => {
    void loadExtras();
  }, [loadExtras, view, extrasTick]);

  // Browser-preview drop path. In the installed app the webview
  // listener above receives dropped paths directly, so an HTML drop
  // here would handle the same files a second time.
  const handleDropFiles = async (dropped: File[]): Promise<void> => {
    if (api.IS_TAURI) return;
    if (refuseIfModalOpen()) return;
    if (!beginOperation()) return;
    try {
      const report: ImportReport = {
        imported: [],
        skipped: [],
        failed: dropped.map((f) => f.name),
        skippedPaths: [],
      };
      const opened = await openReviewForReport(report);
      if (!opened && !importStateRef.current) pushToast(t.noResults, 'error');
    } catch (e) {
      pushToast(errMsg(e), 'error');
    } finally {
      endOperation();
    }
  };
  // Settings stays reachable while the library is loading or failed
  // to open; every other view shows the load state instead.
  const loadBlock = loadBlockForView(view, loading, error !== '');
  const libraryEmpty = !loading && summary != null && summary.total === 0;
  const libraryPath = summary?.libraryPath ?? '';
  const pathParts = splitPath(libraryPath);

  const themeValue: ThemeContextValue = useMemo(
    () => ({ tokens, mode: effectiveMode, kindColors }),
    [tokens, effectiveMode, kindColors],
  );

  return (
    <MotionConfig reducedMotion="user">
      <ThemeContext.Provider value={themeValue}>
        <div className={`app-shell${lanRunning ? ' has-lan' : ''}`}>
          <TitleBar t={t} />
          <div className="app-body">
          <Sidebar
            t={t}
            fa={fa}
            view={view}
            onNavigate={(v: ViewId) => {
              if (!detailNavigationAllowed()) return;
              setView(v);
              setDetailId(null);
            }}
            total={summary?.total ?? 0}
            unclassifiedCount={summary?.unclassified ?? 0}
            version={version}
            modeIsDark={effectiveMode === 'dark'}
            onToggleMode={() =>
              setMode(effectiveMode === 'dark' ? 'light' : 'dark')
            }
            onOpenHelp={() => openDialogGuarded(() => setHelpOpen(true))}
            onOpenFeedback={() => openDialogGuarded(() => setFeedbackOpen(true))}
          />

          <div className="main-col">
            <header className="topbar">
              <span className="topbar-path" dir="ltr" title={libraryPath}>
                {pathParts.parent && (
                  <span className="topbar-path-parent">{pathParts.parent}</span>
                )}
                <span className="topbar-path-name">{pathParts.name || '…'}</span>
              </span>
              <span className="topbar-spacer" />
              {isLibraryView && (
                <>
                  <button
                    type="button"
                    className="btn btn-ghost topbar-add"
                    disabled={operationBusy}
                    aria-busy={operationBusy || undefined}
                    onClick={() => void handleImport('folder')}
                  >
                    <Icon name="folder-open" size={15} />
                    <span className="topbar-add-label">{t.addFolder}</span>
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary topbar-add"
                    disabled={operationBusy}
                    aria-busy={operationBusy || undefined}
                    onClick={() => void handleImport('files')}
                  >
                    <Icon name="plus" size={15} />
                    <span className="topbar-add-label">{t.addFiles}</span>
                  </button>
                </>
              )}
              <button
                type="button"
                className={`icon-btn${lanRunning ? ' lan-active' : ''}`}
                disabled={operationBusy}
                onClick={() => openDialogGuarded(() => setShareOpen(true))}
                aria-label={t.shareTitle}
                title={t.shareTitle}
              >
                <Icon name="share-2" size={17} />
                {lanRunning && <span className="lan-dot" aria-hidden="true" />}
              </button>
              <button
                type="button"
                className="icon-btn"
                onClick={() => void boot()}
                aria-label="reload"
                title={t.retry}
              >
                <span className={loading ? 'spin' : ''} style={{ display: 'inline-flex' }}>
                  <Icon name="refresh-cw" size={17} />
                </span>
              </button>
            </header>

            {!api.IS_TAURI && (
              <div className="preview-banner" role="note">
                <Icon name="info" size={15} />
                {t.browserPreview}
              </div>
            )}

            {lanRunning && (
              <LanBanner
                t={t}
                fa={fa}
                expiresAt={lanExpiresAt}
                autoStop={lanAutoStop}
                busy={lanBusy}
                onView={() => openDialogGuarded(() => setShareOpen(true))}
                onStop={() => void handleLanStop()}
                onExpire={() => void refreshLan()}
              />
            )}

            <main className="content">
              <AnimatePresence mode="wait" initial={false}>
                <motion.div
                  key={view}
                  className="screen-anim"
                  initial={{ opacity: 0 }}
                  animate={{ opacity: 1 }}
                  exit={{ opacity: 0 }}
                  transition={{ duration: 0.16, ease: 'easeOut' }}
                >
                  {loadBlock === 'error' ? (
                    <div className="screen-pad">
                      <div className="error-card">
                        <span className="error-icon">
                          <Icon name="triangle-alert" size={26} />
                        </span>
                        <h2>{t.errorTitle}</h2>
                        <p className="mono" dir="auto">
                          {error}
                        </p>
                        <button type="button" className="btn btn-primary" onClick={() => void boot()}>
                          <Icon name="refresh-cw" size={16} />
                          {t.retry}
                        </button>
                      </div>
                    </div>
                  ) : loadBlock === 'loading' ? (
                    <SkeletonList />
                  ) : isLibraryView && libraryEmpty ? (
                    <EmptyState
                      t={t}
                      onSeed={() => void handleSeed()}
                      seeding={seeding}
                      busy={operationBusy}
                      onAddFiles={() => void handleImport('files')}
                    />
                  ) : view === 'stats' ? (
                    <StatsScreen
                      t={t}
                      fa={fa}
                      stats={stats}
                      loadError={statsError}
                      onRetry={() => setExtrasTick((n) => n + 1)}
                    />
                  ) : view === 'history' ? (
                    <HistoryScreen
                      t={t}
                      fa={fa}
                      entries={history}
                      loadError={historyError}
                      onRetry={() => setExtrasTick((n) => n + 1)}
                    />
                  ) : view === 'trash' ? (
                    <TrashScreen
                      t={t}
                      fa={fa}
                      entries={trashEntries}
                      loadError={trashError}
                      onRetry={() => setTrashTick((n) => n + 1)}
                      onRestore={handleRestoreTrash}
                      onPurge={handlePurgeTrash}
                      onEmpty={handleEmptyTrash}
                      operationBusy={operationBusy}
                    />
                  ) : view === 'settings' ? (
                    <SettingsScreen
                      t={t}
                      fa={fa}
                      family={family}
                      setFamily={setFamily}
                      mode={mode}
                      setMode={setMode}
                      fontSize={fontSize}
                      setFontSize={setFontSize}
                      lang={lang}
                      setLang={setLang}
                      version={version}
                      libraryPath={summary?.libraryPath ?? ''}
                      onRestoreBackup={() => void handleRestoreBackup()}
                      detect={detect}
                      onDetectChange={(b: boolean) => void handleDetectChange(b)}
                      operationBusy={operationBusy}
                      onRelocate={async (dest: string): Promise<boolean> => {
                        if (!beginOperation()) return false;
                        try {
                          const path = await api.relocateLibrary(dest);
                          clearLibraryScopedState();
                          await boot();
                          await loadExtras();
                          pushToast(path ? t.relocationDone : t.relocationSame);
                          return true;
                        } catch (e) {
                          pushToast(errMsg(e), 'error');
                          return false;
                        } finally {
                          endOperation();
                        }
                      }}
                      onSwitchLibrary={async (dest: string): Promise<boolean> => {
                        if (!beginOperation()) return false;
                        try {
                          await api.switchLibrary(dest);
                          clearLibraryScopedState();
                          await boot();
                          await loadExtras();
                          pushToast(t.switchDone);
                          return true;
                        } catch (e) {
                          pushToast(errMsg(e), 'error');
                          return false;
                        } finally {
                          endOperation();
                        }
                      }}
                      onPickFolder={async (): Promise<string | null> => {
                        try {
                          return await api.pickLibraryFolder();
                        } catch (e) {
                          pushToast(errMsg(e), 'error');
                          return null;
                        }
                      }}
                    />
                  ) : (
                    <LibraryScreen
                      t={t}
                      fa={fa}
                      view={view}
                      files={files}
                      summary={summary}
                      detailFile={detailFile}
                      onOpenFile={(file: LibraryFile) => setDetailId(file.id)}
                      onOpenFileExternal={(file: LibraryFile) => void handleOpenFile(file)}
                      onCloseDetail={() => setDetailId(null)}
                      onSaveMeta={handleSaveMeta}
                      onJumpToFile={(id: number) => setDetailId(id)}
                      onDeleteFiles={handleDeleteFiles}
                      onBulkEdit={(ids: number[]) =>
                        openDialogGuarded(() => setBulkIds(ids))
                      }
                      onNotify={(msg: string) => pushToast(msg)}
                      onOpenPackageModal={() =>
                        openDialogGuarded(() => setPackageOpen(true))
                      }
                      onVerifyPackage={() => void handleVerifyPackage()}
                      onImportPackage={() => void handleImportPackage()}
                      onExportBackup={() => void handleExportBackup()}
                      onExportPackage={handleExportPackage}
                      onNavigate={setView}
                      resetKey={libraryResetKey}
                      sortKey={sortKey}
                      setSortKey={setSortKey}
                      onDropFiles={handleDropFiles}
                      nativeDragOver={nativeDragging}
                      busy={operationBusy}
                      focusSearch={focusSearchRequest}
                      onSearchFocused={() => setFocusSearchRequest(false)}
                    />
                  )}
                </motion.div>
              </AnimatePresence>
            </main>
          </div>
          </div>

          <AnimatePresence>
            {importState && (
              <ImportReviewModal
                t={t}
                fa={fa}
                items={importState.items}
                skipped={importState.skipped}
                skippedPaths={importState.skippedPaths}
                failed={importState.failed}
                missingNotice={
                  importState.missingCount > 0
                    ? `${formatCount(importState.missingCount, fa)} ${t.importedNotShown}`
                    : ''
                }
                subjects={summary?.subjects ?? []}
                onClose={() => setImportState(null)}
                onSaveAll={handleSaveAllImport}
              />
            )}
          </AnimatePresence>

          <AnimatePresence>
            {bulkIds && (
              <BulkEditModal
                t={t}
                fa={fa}
                count={bulkIds.length}
                subjects={(summary?.subjects ?? []).map((s) => s.name)}
                onClose={() => setBulkIds(null)}
                onApply={handleBulkApply}
              />
            )}
          </AnimatePresence>

          <AnimatePresence>
            {packageOpen && (
              <PackageModal
                t={t}
                fa={fa}
                files={files}
                subjects={summary?.subjects ?? []}
                onClose={() => setPackageOpen(false)}
                onExport={handleExportPackage}
              />
            )}
          </AnimatePresence>

          <AnimatePresence>
            {verifyReport && (
              <VerifyModal
                t={t}
                report={verifyReport}
                onClose={() => setVerifyReport(null)}
              />
            )}
          </AnimatePresence>

          <AnimatePresence>
            {shareOpen && (
              <ShareModal
                t={t}
                fa={fa}
                onClose={() => setShareOpen(false)}
                onLanChange={handleLanInfoChange}
              />
            )}
          </AnimatePresence>

          <AnimatePresence>
            {helpOpen && <HelpModal t={t} onClose={() => setHelpOpen(false)} />}
          </AnimatePresence>

          <AnimatePresence>
            {feedbackOpen && (
              <FeedbackModal
                t={t}
                version={version}
                onClose={() => setFeedbackOpen(false)}
                onDone={(msg: string) => pushToast(msg)}
              />
            )}
          </AnimatePresence>

          <div className="toast-stack" aria-live="polite">
            <AnimatePresence>
              {toasts.map((toast) => (
                <motion.div
                  key={toast.id}
                  className={`toast ${toast.kind}`}
                  initial={{ opacity: 0, y: 10 }}
                  animate={{ opacity: 1, y: 0 }}
                  exit={{ opacity: 0, y: 6 }}
                  transition={{ duration: 0.18, ease: 'easeOut' }}
                >
                  <Icon
                    name={toast.kind === 'error' ? 'triangle-alert' : 'check'}
                    size={16}
                  />
                  <span>{toast.message}</span>
                </motion.div>
              ))}
            </AnimatePresence>
          </div>
        </div>
      </ThemeContext.Provider>
    </MotionConfig>
  );
}
