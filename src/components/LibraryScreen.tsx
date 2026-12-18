// The library: header, ledger strip, search + filters, the file list,
// selection dock, context menu, and the detail inspector.
import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import FileRow from './FileRow';
import DetailPane from './DetailPane';
import SubjectSelect from './SubjectSelect';
import ContextMenu from './ContextMenu';
import { StatCard } from './ui';
import { useTheme } from '../lib/theme-context';
import { KINDS } from '../theme';
import { persianDigits } from '../lib/normalize';
import { formatCount, formatSize } from '../lib/format';
import { buildSearchIndex, filterPreparedFiles } from '../lib/search';
import {
  checkedNotShownCount,
  duplicateSelectionIds,
} from '../lib/selection';
import { detailNavigationAllowed } from '../lib/detail-guard';
import type { Strings } from '../i18n';
import type {
  LibraryFile,
  LibrarySummary,
  UpdateFileMetaPayload,
  SortKey,
  ViewId,
} from '../lib/types';

const PAGE_SIZE = 100;

type MenuState = { x: number; y: number; fileId: number };

export default function LibraryScreen({
  t,
  fa,
  view,
  files,
  summary,
  detailFile,
  onOpenFile,
  onOpenFileExternal,
  onCloseDetail,
  onSaveMeta,
  onJumpToFile,
  onDeleteFiles,
  onBulkEdit,
  onNotify,
  onOpenPackageModal,
  onVerifyPackage,
  onImportPackage,
  onExportBackup,
  onExportPackage,
  onNavigate,
  resetKey = 0,
  sortKey,
  setSortKey,
  onDropFiles,
  nativeDragOver = false,
  busy = false,
  focusSearch = false,
  onSearchFocused,
}: {
  t: Strings;
  fa: boolean;
  view: ViewId;
  files: LibraryFile[];
  summary: LibrarySummary | null;
  detailFile: LibraryFile | null;
  onOpenFile: (file: LibraryFile) => void;
  /** Open the stored file in the OS default viewer. */
  onOpenFileExternal: (file: LibraryFile) => void;
  onCloseDetail: () => void;
  onSaveMeta: (payload: UpdateFileMetaPayload) => Promise<LibraryFile>;
  onJumpToFile: (id: number) => void;
  onDeleteFiles: (ids: number[]) => Promise<boolean>;
  onBulkEdit: (ids: number[]) => void;
  onNotify: (message: string) => void;
  onOpenPackageModal: () => void;
  onVerifyPackage: () => void;
  onImportPackage: () => void;
  onExportBackup: () => void;
  onExportPackage: (ids: number[]) => Promise<boolean>;
  onNavigate: (v: ViewId) => void;
  /** Bumped when a different library is opened; clears the local search text. */
  resetKey?: number;
  sortKey: SortKey;
  setSortKey: (s: SortKey) => void;
  onDropFiles: (files: File[]) => Promise<void>;
  nativeDragOver?: boolean;
  /** A package/import operation is running; its triggers stay disabled. */
  busy?: boolean;
  /** Focus the search box on mount/change, after the view transition. */
  focusSearch?: boolean;
  onSearchFocused?: () => void;
}) {
  const { kindColors } = useTheme();
  const [query, setQuery] = useState('');
  const resetKeyRef = useRef(resetKey);
  const [kindFilter, setKindFilter] = useState<string>('all');
  const [subjectFilter, setSubjectFilter] = useState<string>('all');
  const [checked, setChecked] = useState<Set<number>>(() => new Set());
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const [confirmDockDelete, setConfirmDockDelete] = useState(false);
  const dockTimer = useRef<number | undefined>(undefined);
  const [confirmMenuDelete, setConfirmMenuDelete] = useState(false);
  const menuDeleteTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    return () => {
      if (dockTimer.current) window.clearTimeout(dockTimer.current);
      if (menuDeleteTimer.current) window.clearTimeout(menuDeleteTimer.current);
    };
  }, []);

  useEffect(() => {
    if (resetKeyRef.current === resetKey) return;
    resetKeyRef.current = resetKey;
    setQuery('');
  }, [resetKey]);

  useEffect(() => {
    setConfirmMenuDelete(false);
    if (menuDeleteTimer.current) window.clearTimeout(menuDeleteTimer.current);
  }, [menu]);

  useEffect(() => {
    setConfirmDockDelete(false);
    if (dockTimer.current) window.clearTimeout(dockTimer.current);
  }, [checked]);

  useEffect(() => {
    if (!focusSearch) return;
    const input = searchInputRef.current;
    if (!input) return;
    input.focus();
    input.select();
    onSearchFocused?.();
  }, [focusSearch, onSearchFocused]);

  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
  }, [query, kindFilter, subjectFilter, view, sortKey]);

  // The applied subject filter must stay selectable: when its subject
  // leaves the summary, reset to "all" instead of filtering invisibly.
  useEffect(() => {
    if (!summary) return;
    if (subjectFilter === 'all' || subjectFilter === 'unclassified') return;
    if (!summary.subjects.some((s) => String(s.id) === subjectFilter)) {
      setSubjectFilter('all');
    }
  }, [summary, subjectFilter]);

  // Normalized search keys are built once per file list and reused for
  // every keystroke; the query used for filtering lags the input
  // slightly so a burst of keystrokes filters once.
  const searchIndex = useMemo(() => buildSearchIndex(files), [files]);
  const [debouncedQuery, setDebouncedQuery] = useState(query);
  useEffect(() => {
    const id = window.setTimeout(() => setDebouncedQuery(query), 150);
    return () => window.clearTimeout(id);
  }, [query]);

  const filtered = useMemo<LibraryFile[]>(() => {
    let prepared =
      view === 'unclassified'
        ? searchIndex.filter((p) => p.file.subjectId == null)
        : searchIndex;
    if (kindFilter !== 'all') prepared = prepared.filter((p) => p.file.kind === kindFilter);
    if (subjectFilter === 'unclassified') {
      prepared = prepared.filter((p) => p.file.subjectId == null);
    } else if (subjectFilter !== 'all') {
      prepared = prepared.filter((p) => p.file.subjectId === Number(subjectFilter));
    }
    const rows: LibraryFile[] = debouncedQuery.trim()
      ? filterPreparedFiles(prepared, debouncedQuery)
      : prepared.map((p) => p.file);
    const sorted = [...rows];
    switch (sortKey) {
      case 'name':
        sorted.sort((a, b) => a.originalName.localeCompare(b.originalName, fa ? 'fa' : 'en'));
        break;
      case 'size':
        sorted.sort((a, b) => b.sizeBytes - a.sizeBytes);
        break;
      case 'subject':
        sorted.sort((a, b) =>
          (a.subjectName ?? '').localeCompare(b.subjectName ?? '', fa ? 'fa' : 'en')
          || a.originalName.localeCompare(b.originalName, fa ? 'fa' : 'en'));
        break;
      default:
        break; // recent: already newest-first from the core
    }
    return sorted;
  }, [searchIndex, view, kindFilter, subjectFilter, debouncedQuery, sortKey, fa]);

  // Selection survives filter and page changes; only ids that no longer
  // exist in the loaded library are dropped. The dock reports how many
  // checked files are outside the rows currently shown.
  useEffect(() => {
    const knownIds = new Set(files.map((f) => f.id));
    setChecked((prev) => {
      let changed = false;
      const next = new Set<number>();
      for (const id of prev) {
        if (knownIds.has(id)) next.add(id);
        else changed = true;
      }
      return changed ? next : prev;
    });
  }, [files]);

  const visible = filtered.slice(0, visibleCount);
  const notShownCount = checkedNotShownCount(
    checked,
    visible.map((f) => f.id),
  );
  const selectionText =
    notShownCount > 0
      ? `${formatCount(checked.size, fa)} ${t.selected} (${formatCount(
          notShownCount,
          fa,
        )} ${t.notShown})`
      : `${formatCount(checked.size, fa)} ${t.selected}`;

  // Opening another file replaces the pane content, so it passes
  // through the pane's discard guard like every other navigation.
  const openDetail = useCallback(
    (file: LibraryFile): void => {
      if (detailFile && file.id !== detailFile.id && !detailNavigationAllowed()) return;
      onOpenFile(file);
    },
    [detailFile, onOpenFile],
  );

  const toggleCheck = useCallback((id: number): void => {
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const uncheck = (ids: number[]): void => {
    setChecked((prev) => {
      const next = new Set(prev);
      for (const id of ids) next.delete(id);
      return next;
    });
  };

  const selectDuplicates = (): void => {
    setChecked(new Set(duplicateSelectionIds(filtered)));
  };

  const handleDockDelete = async (): Promise<void> => {
    if (!confirmDockDelete) {
      setConfirmDockDelete(true);
      if (dockTimer.current) window.clearTimeout(dockTimer.current);
      dockTimer.current = window.setTimeout(() => setConfirmDockDelete(false), 3000);
      return;
    }
    if (dockTimer.current) window.clearTimeout(dockTimer.current);
    setConfirmDockDelete(false);
    const ids = [...checked];
    const ok = await onDeleteFiles(ids);
    if (ok) setChecked(new Set());
  };

  const openMenu = useCallback((file: LibraryFile, e: ReactMouseEvent): void => {
    e.preventDefault();
    const x = Math.min(e.clientX, window.innerWidth - 260);
    const y = Math.min(e.clientY, window.innerHeight - 290);
    setMenu({ x: Math.max(8, x), y: Math.max(8, y), fileId: file.id });
  }, []);

  const menuFile = menu ? files.find((f) => f.id === menu.fileId) ?? null : null;

  const handleMenuDeleteClick = async (): Promise<void> => {
    if (!menuFile) return;
    if (!confirmMenuDelete) {
      setConfirmMenuDelete(true);
      if (menuDeleteTimer.current) window.clearTimeout(menuDeleteTimer.current);
      menuDeleteTimer.current = window.setTimeout(() => setConfirmMenuDelete(false), 3000);
      return;
    }
    if (menuDeleteTimer.current) window.clearTimeout(menuDeleteTimer.current);
    setConfirmMenuDelete(false);
    const id = menuFile.id;
    setMenu(null);
    const ok = await onDeleteFiles([id]);
    if (ok) uncheck([id]);
  };

  const copyStoredPath = (file: LibraryFile): void => {
    const base = (summary?.libraryPath ?? '').replace(/[/\\]+$/, '');
    const path = base ? `${base}/files/${file.storedName}` : `files/${file.storedName}`;
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard
        .writeText(path)
        .then(() => onNotify(t.copied))
        .catch(() => onNotify(path));
    } else {
      onNotify(path);
    }
  };

  const subjectOptions = [
    { value: 'all', label: t.allFiles },
    { value: 'unclassified', label: t.noSubject },
    ...(summary?.subjects ?? []).map((s) => ({
      value: String(s.id),
      label: `${s.name} (${fa ? persianDigits(s.count) : s.count})`,
    })),
  ];

  const title = view === 'unclassified' ? t.navUnclassified : t.allFiles;
  const unclassifiedTotal = files.filter((f) => f.subjectId == null).length;
  const narrowed = filtered.length !== (view === 'unclassified' ? unclassifiedTotal : files.length);
  const scopeTotal = view === 'unclassified' ? unclassifiedTotal : files.length;
  let subtitle = t.tagline;
  if (view === 'unclassified') {
    subtitle = narrowed
      ? `${formatCount(filtered.length, fa)} ${t.of} ${formatCount(scopeTotal, fa)} ${t.totalFiles}`
      : t.unclassifiedSub;
  } else if (narrowed) {
    subtitle = `${formatCount(filtered.length, fa)} ${t.of} ${formatCount(scopeTotal, fa)} ${t.totalFiles}`;
  }

  return (
    <div
      className={`library-wrap ${dragOver || nativeDragOver ? 'is-dragover' : ''}`}
      onDragOver={(e) => {
        e.preventDefault();
        setDragOver(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragOver(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragOver(false);
        const dropped = Array.from(e.dataTransfer.files);
        if (dropped.length) void onDropFiles(dropped);
      }}
    >
      {(dragOver || nativeDragOver) && (
        <div className="drop-overlay">
          <div>
            <Icon name="upload" size={40} />
            <p>{t.dropToImport}</p>
          </div>
        </div>
      )}
      <div className="library-head">
        <div>
          <h1 className="screen-title">{title}</h1>
          <p className="screen-sub">{subtitle}</p>
        </div>
      </div>

      {view !== 'unclassified' && summary && (
        <div className="stat-row">
          <StatCard label={t.totalFiles}>{formatCount(summary.total, fa)}</StatCard>
          <StatCard label={t.totalSubjects}>
            {formatCount(summary.subjects.length, fa)}
          </StatCard>
          <StatCard
            label={t.navUnclassified}
            onClick={() => {
              if (detailNavigationAllowed()) onNavigate('unclassified');
            }}
          >
            {formatCount(summary.unclassified, fa)}
          </StatCard>
          <StatCard label={t.wastedBytes}>
            <span dir="ltr">{formatSize(summary.dupWastedBytes, fa)}</span>
          </StatCard>
        </div>
      )}

      <div className="toolbar">
        <div className="toolbar-row">
          <div className="search-box">
            <Icon name="search" size={17} />
            <input
              ref={searchInputRef}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t.searchPlaceholder}
              aria-label={t.searchPlaceholder}
            />
          </div>

          <SubjectSelect
            options={[
              { value: 'recent', label: t.sortRecent },
              { value: 'name', label: t.sortName },
              { value: 'size', label: t.sortSize },
              { value: 'subject', label: t.sortSubject },
            ]}
            value={sortKey}
            onChange={(v: string) => setSortKey(v as SortKey)}
            ariaLabel={t.sortLabel}
            prefix={t.sortLabel}
          />
          <SubjectSelect
            options={subjectOptions}
            value={subjectFilter}
            onChange={setSubjectFilter}
            ariaLabel={t.subject}
            prefix={t.subject}
          />
        </div>

        <div className="filter-row">
          <div className="chip-row" role="group" aria-label={t.kind}>
            <button
              type="button"
              className={`chip ${kindFilter === 'all' ? 'on' : ''}`}
              aria-pressed={kindFilter === 'all'}
              onClick={() => setKindFilter('all')}
            >
              {t.allFiles}
            </button>
            {KINDS.map((k) => (
              <button
                key={k}
                type="button"
                className={`chip ${kindFilter === k ? 'on' : ''}`}
                aria-pressed={kindFilter === k}
                onClick={() => setKindFilter(k)}
              >
                <span
                  className="chip-dot"
                  style={{ backgroundColor: kindColors[k] }}
                />
                {k}
              </button>
            ))}
          </div>

          <div className="package-actions" aria-busy={busy || undefined}>
            <button type="button" className="btn btn-ghost btn-sm" onClick={onOpenPackageModal} disabled={busy}>
              <Icon name="package" size={15} />
              {t.makePackage}
            </button>
            <button type="button" className="btn btn-ghost btn-sm" onClick={onVerifyPackage} disabled={busy}>
              <Icon name="circle-check" size={15} />
              {t.verifyPackage}
            </button>
            <button type="button" className="btn btn-ghost btn-sm" onClick={onImportPackage} disabled={busy}>
              <Icon name="download" size={15} />
              {t.importPackage}
            </button>
            <button type="button" className="btn btn-ghost btn-sm" onClick={onExportBackup} disabled={busy}>
              <Icon name="archive" size={15} />
              {t.backupLibrary}
            </button>
          </div>
        </div>
      </div>

      {filtered.length === 0 ? (
        <div className="no-results">
          <span className="no-results-icon">
            <Icon name="search" size={22} />
          </span>
          <h2>{t.noResults}</h2>
          <p>{t.noResultsHint}</p>
        </div>
      ) : (
        <>
          <ul className="file-rows">
            {visible.map((file) => (
              <FileRow
                key={file.id}
                file={file}
                t={t}
                fa={fa}
                checked={checked.has(file.id)}
                active={detailFile?.id === file.id}
                onToggleCheck={toggleCheck}
                onOpen={openDetail}
                onOpenExternal={onOpenFileExternal}
                onContextMenu={openMenu}
              />
            ))}
          </ul>

          <div className="list-foot">
            <span>
              {t.showing} {fa ? persianDigits(visible.length) : visible.length} {t.of}{' '}
              {formatCount(filtered.length, fa)}
            </span>
            {visibleCount < filtered.length && (
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setVisibleCount((c: number) => c + PAGE_SIZE)}
              >
                {t.showMore}
              </button>
            )}
          </div>
        </>
      )}

      <AnimatePresence>
        {checked.size > 0 && (
          <motion.div
            className="selection-dock"
            initial={{ y: 24, opacity: 0 }}
            animate={{ y: 0, opacity: 1 }}
            exit={{ y: 16, opacity: 0 }}
            transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
          >
            <span className="dock-count">{selectionText}</span>
            <button type="button" className="dock-btn" onClick={selectDuplicates}>
              <Icon name="copy" size={15} />
              {t.selectDuplicates}
            </button>
            <button
              type="button"
              className="dock-btn"
              disabled={busy}
              onClick={() => void onExportPackage([...checked])}
            >
              <Icon name="package" size={15} />
              {t.makePackage}
            </button>
            <button
              type="button"
              className="dock-btn"
              disabled={busy}
              onClick={() => onBulkEdit([...checked])}
            >
              <Icon name="grid" size={15} />
              {t.bulkClassify}
            </button>
            <button
              type="button"
              className={`dock-btn danger${confirmDockDelete ? ' armed' : ''}`}
              disabled={busy}
              onClick={() => void handleDockDelete()}
            >
              <Icon name="trash-2" size={15} />
              {confirmDockDelete
                ? `${t.confirmAction} ${t.deleteToTrash}${
                    notShownCount > 0
                      ? ` (${formatCount(notShownCount, fa)} ${t.notShown})`
                      : ''
                  }`
                : t.deleteToTrash}
            </button>
            <button
              type="button"
              className="dock-btn"
              onClick={() => setChecked(new Set())}
            >
              <Icon name="x" size={15} />
              {t.clearSelection}
            </button>
          </motion.div>
        )}
      </AnimatePresence>

      <AnimatePresence>
        {detailFile && (
          <DetailPane
            key={detailFile.id}
            file={detailFile}
            t={t}
            fa={fa}
            subjects={summary?.subjects ?? []}
            libraryPath={summary?.libraryPath ?? ''}
            onClose={onCloseDetail}
            onOpenExternal={onOpenFileExternal}
            onSave={onSaveMeta}
            onJump={onJumpToFile}
            onDelete={async (f) => {
              const ok = await onDeleteFiles([f.id]);
              if (ok) uncheck([f.id]);
            }}
            allFiles={files}
          />
        )}
      </AnimatePresence>

      <AnimatePresence>
        {menu && menuFile && (
          <ContextMenu
            x={menu.x}
            y={menu.y}
            onClose={() => setMenu(null)}
          >
            <button
              type="button"
              role="menuitem" className="ctx-item"
              onClick={() => {
                onOpenFileExternal(menuFile);
                setMenu(null);
              }}
            >
              <Icon name="external-link" size={15} />
              {t.openFile}
            </button>
            <button
              type="button"
              role="menuitem" className="ctx-item"
              onClick={() => {
                openDetail(menuFile);
                setMenu(null);
              }}
            >
              <Icon name="file-text" size={15} />
              {t.menuDetails}
            </button>
            <button
              type="button"
              role="menuitem" className="ctx-item"
              onClick={() => {
                toggleCheck(menuFile.id);
                setMenu(null);
              }}
            >
              <Icon name={checked.has(menuFile.id) ? 'x' : 'check'} size={15} />
              {checked.has(menuFile.id) ? t.menuDeselect : t.menuSelect}
            </button>
            <button
              type="button"
              role="menuitem" className="ctx-item"
              onClick={() => {
                const duplicateIds = menuFile.issue.duplicateIds;
                if (duplicateIds.length === 0) {
                  onNotify(t.noResults);
                } else {
                  setChecked(new Set(duplicateIds));
                }
                setMenu(null);
              }}
            >
              <Icon name="copy" size={15} />
              {t.menuSelectDuplicates}
            </button>
            <button
              type="button"
              role="menuitem" className="ctx-item"
              onClick={() => {
                copyStoredPath(menuFile);
                setMenu(null);
              }}
            >
              <Icon name="link" size={15} />
              {t.menuCopyPath}
            </button>
            <div className="ctx-sep" />
            <button
              type="button"
              role="menuitem" className={`ctx-item danger${confirmMenuDelete ? ' armed' : ''}`}
              onClick={() => void handleMenuDeleteClick()}
            >
              <Icon name="trash-2" size={15} />
              {confirmMenuDelete ? `${t.confirmAction} ${t.deleteToTrash}` : t.deleteToTrash}
            </button>
          </ContextMenu>
        )}
      </AnimatePresence>
    </div>
  );
}
