// The library: stat cards, search + filters, the ruled file list,
// selection dock, context menu, and the detail inspector.
import { useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import FileRow from './FileRow';
import DetailPane from './DetailPane';
import SubjectSelect from './SubjectSelect';
import ContextMenu from './ContextMenu';
import { AnimatedNumber, StatCard } from './ui';
import { useTheme } from '../lib/theme-context';
import { KINDS } from '../theme';
import { persianDigits } from '../lib/normalize';
import { formatCount, formatSize } from '../lib/format';
import { fileMatchesSearch } from '../lib/search';
import { duplicateSelectionIds } from '../lib/selection';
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
  query,
  setQuery,
  sortKey,
  setSortKey,
  onDropFiles,
  nativeDragOver = false,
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
  onDeleteFiles: (ids: number[]) => Promise<void>;
  onBulkEdit: (ids: number[]) => void;
  onNotify: (message: string) => void;
  onOpenPackageModal: () => void;
  onVerifyPackage: () => void;
  onImportPackage: () => void;
  onExportBackup: () => void;
  onExportPackage: (ids: number[]) => Promise<void>;
  onNavigate: (v: ViewId) => void;
  query: string;
  setQuery: (q: string) => void;
  sortKey: SortKey;
  setSortKey: (s: SortKey) => void;
  onDropFiles: (files: File[]) => Promise<void>;
  nativeDragOver?: boolean;
}) {
  const { kindColors } = useTheme();
  const [kindFilter, setKindFilter] = useState<string>('all');
  const [subjectFilter, setSubjectFilter] = useState<string>('all');
  const [checked, setChecked] = useState<Set<number>>(() => new Set());
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [confirmDockDelete, setConfirmDockDelete] = useState(false);
  const dockTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    return () => {
      if (dockTimer.current) window.clearTimeout(dockTimer.current);
    };
  }, []);

  useEffect(() => {
    setConfirmDockDelete(false);
    if (dockTimer.current) window.clearTimeout(dockTimer.current);
  }, [checked]);

  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
  }, [query, kindFilter, subjectFilter, view, sortKey]);

  const filtered = useMemo<LibraryFile[]>(() => {
    let rows: LibraryFile[] =
      view === 'unclassified' ? files.filter((f) => f.subjectId == null) : files;
    if (kindFilter !== 'all') rows = rows.filter((f) => f.kind === kindFilter);
    if (subjectFilter === 'unclassified') {
      rows = rows.filter((f) => f.subjectId == null);
    } else if (subjectFilter !== 'all') {
      rows = rows.filter((f) => f.subjectId === Number(subjectFilter));
    }
    if (query.trim()) {
      rows = rows.filter((f) => fileMatchesSearch(f, query));
    }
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
  }, [files, view, kindFilter, subjectFilter, query, sortKey, fa]);

  const visible = filtered.slice(0, visibleCount);

  const toggleCheck = (id: number): void => {
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const uncheck = (ids: number[]): void => {
    setChecked((prev) => {
      const next = new Set(prev);
      for (const id of ids) next.delete(id);
      return next;
    });
  };

  const selectDuplicates = (): void => {
    setChecked(new Set(duplicateSelectionIds(files)));
  };

  const handleDockDelete = async (): Promise<void> => {
    if (!confirmDockDelete) {
      setConfirmDockDelete(true);
      dockTimer.current = window.setTimeout(() => setConfirmDockDelete(false), 3000);
      return;
    }
    if (dockTimer.current) window.clearTimeout(dockTimer.current);
    setConfirmDockDelete(false);
    const ids = [...checked];
    setChecked(new Set());
    await onDeleteFiles(ids);
  };

  const openMenu = (file: LibraryFile, e: ReactMouseEvent): void => {
    e.preventDefault();
    const x = Math.min(e.clientX, window.innerWidth - 260);
    const y = Math.min(e.clientY, window.innerHeight - 290);
    setMenu({ x: Math.max(8, x), y: Math.max(8, y), fileId: file.id });
  };

  const menuFile = menu ? files.find((f) => f.id === menu.fileId) ?? null : null;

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
        <motion.div
          className="drop-overlay"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
        >
          <motion.div
            animate={{ y: [0, -8, 0] }}
            transition={{ duration: 1.2, repeat: Infinity, ease: 'easeInOut' }}
          >
            <Icon name="upload" size={40} />
            <p>{t.dropToImport}</p>
          </motion.div>
        </motion.div>
      )}
      <div className="library-head">
        <div>
          <h1 className="screen-title">{title}</h1>
          <p className="screen-sub">
            {formatCount(filtered.length, fa)} {t.totalFiles}
            {summary?.libraryPath ? ` · ${summary.libraryPath}` : ''}
          </p>
        </div>
      </div>

      {view !== 'unclassified' && summary && (
        <div className="stat-row">
          <StatCard icon="file-text" label={t.totalFiles} delay={0}>
            <AnimatedNumber value={summary.total} format={(n) => formatCount(n, fa)} />
          </StatCard>
          <StatCard icon="book-open" label={t.totalSubjects} delay={0.06}>
            <AnimatedNumber
              value={summary.subjects.length}
              format={(n) => formatCount(n, fa)}
            />
          </StatCard>
          <StatCard
            icon="circle-help"
            label={t.navUnclassified}
            delay={0.12}
            onClick={() => onNavigate('unclassified')}
          >
            <AnimatedNumber value={summary.unclassified} format={(n) => formatCount(n, fa)} />
          </StatCard>
          <StatCard icon="copy" label={t.wastedBytes} delay={0.18}>
            <AnimatedNumber value={summary.dupWastedBytes} format={(n) => formatSize(n, fa)} />
          </StatCard>
        </div>
      )}

      <div className="toolbar">
        <div className="search-box">
          <Icon name="search" size={18} />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t.searchPlaceholder}
            aria-label={t.searchPlaceholder}
          />
          <span className="search-bar" />
        </div>

        <div className="filter-row">
          <div className="chip-row" role="tablist" aria-label={t.kind}>
            <button
              type="button"
              className={`chip ${kindFilter === 'all' ? 'on' : ''}`}
              onClick={() => setKindFilter('all')}
            >
              {t.allFiles}
            </button>
            {KINDS.map((k) => (
              <button
                key={k}
                type="button"
                className={`chip ${kindFilter === k ? 'on' : ''}`}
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
          />
          <SubjectSelect
            options={subjectOptions}
            value={subjectFilter}
            onChange={setSubjectFilter}
            ariaLabel={t.subject}
          />
        </div>

        <div className="package-actions">
          <button type="button" className="btn btn-ghost btn-sm" onClick={onOpenPackageModal}>
            <Icon name="package" size={15} />
            {t.makePackage}
          </button>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onVerifyPackage}>
            <Icon name="circle-check" size={15} />
            {t.verifyPackage}
          </button>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onImportPackage}>
            <Icon name="download" size={15} />
            {t.importPackage}
          </button>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onExportBackup}>
            <Icon name="archive" size={15} />
            {t.backupLibrary}
          </button>
        </div>
      </div>

      {filtered.length === 0 ? (
        <motion.div
          className="no-results"
          initial={{ opacity: 0, y: 12 }}
          animate={{ opacity: 1, y: 0 }}
        >
          <span className="no-results-icon">
            <Icon name="search" size={26} />
          </span>
          <h2>{t.noResults}</h2>
          <p>{t.noResultsHint}</p>
        </motion.div>
      ) : (
        <>
          <ul className="file-rows">
            <AnimatePresence>
              {visible.map((file, i) => (
                <FileRow
                  key={file.id}
                  index={i}
                  file={file}
                  t={t}
                  fa={fa}
                  checked={checked.has(file.id)}
                  active={detailFile?.id === file.id}
                  onToggleCheck={toggleCheck}
                  onOpen={onOpenFile}
                  onOpenExternal={onOpenFileExternal}
                  onContextMenu={openMenu}
                />
              ))}
            </AnimatePresence>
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
            initial={{ y: 80, opacity: 0, scale: 0.95 }}
            animate={{ y: 0, opacity: 1, scale: 1 }}
            exit={{ y: 80, opacity: 0, scale: 0.95 }}
            transition={{ type: 'spring', stiffness: 340, damping: 30 }}
          >
            <span className="dock-count">
              {formatCount(checked.size, fa)} {t.selected}
            </span>
            <button type="button" className="dock-btn" onClick={selectDuplicates}>
              <Icon name="copy" size={15} />
              {t.selectDuplicates}
            </button>
            <button
              type="button"
              className="dock-btn"
              onClick={() => void onExportPackage([...checked])}
            >
              <Icon name="package" size={15} />
              {t.makePackage}
            </button>
            <button
              type="button"
              className="dock-btn"
              onClick={() => onBulkEdit([...checked])}
            >
              <Icon name="grid" size={15} />
              {t.bulkClassify}
            </button>
            <button
              type="button"
              className={`dock-btn danger${confirmDockDelete ? ' armed' : ''}`}
              onClick={() => void handleDockDelete()}
            >
              <Icon name="trash-2" size={15} />
              {confirmDockDelete ? `${t.confirmAction} ${t.deleteToTrash}` : t.deleteToTrash}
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
            onDelete={(f) => {
              uncheck([f.id]);
              return onDeleteFiles([f.id]);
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
              className="ctx-item"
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
              className="ctx-item"
              onClick={() => {
                onOpenFile(menuFile);
                setMenu(null);
              }}
            >
              <Icon name="file-text" size={15} />
              {t.menuDetails}
            </button>
            <button
              type="button"
              className="ctx-item"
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
              className="ctx-item"
              onClick={() => {
                setChecked(new Set(menuFile.issue.duplicateIds));
                setMenu(null);
              }}
            >
              <Icon name="copy" size={15} />
              {t.menuSelectDuplicates}
            </button>
            <button
              type="button"
              className="ctx-item"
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
              className="ctx-item danger"
              onClick={() => {
                uncheck([menuFile.id]);
                setMenu(null);
                void onDeleteFiles([menuFile.id]);
              }}
            >
              <Icon name="trash-2" size={15} />
              {t.deleteToTrash}
            </button>
          </ContextMenu>
        )}
      </AnimatePresence>
    </div>
  );
}
