// The library: stat cards, search + filters, the ruled file list,
// selection dock, context menu, and the detail inspector.
import { useEffect, useMemo, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import FileRow from './FileRow';
import DetailPane from './DetailPane';
import SubjectSelect from './SubjectSelect';
import ContextMenu from './ContextMenu';
import { AnimatedNumber } from './ui';
import { useTheme } from '../lib/theme-context';
import { KINDS } from '../theme';
import { matchKey, persianDigits } from '../lib/normalize';
import { formatCount, formatSize } from '../lib/format';
import type { Strings } from '../i18n';
import type {
  LibraryFile,
  LibrarySummary,
  UpdateFileMetaPayload,
  SortKey,
  ViewId,
} from '../lib/types';

const PAGE_SIZE = 100;

function StatCard({
  icon,
  label,
  value,
  format,
  hint,
  onClick,
  delay,
}: {
  icon: string;
  label: string;
  value: number;
  format: (n: number) => string;
  hint?: string;
  onClick?: () => void;
  delay: number;
}) {
  return (
    <motion.button
      type="button"
      className={`stat-card ${onClick ? 'clickable' : ''}`}
      initial={{ opacity: 0, y: 16 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ delay, type: 'spring', stiffness: 300, damping: 28 }}
      whileHover={onClick ? { y: -3 } : undefined}
      whileTap={onClick ? { scale: 0.98 } : undefined}
      onClick={onClick}
      disabled={!onClick}
    >
      <span className="stat-icon">
        <Icon name={icon} size={20} />
      </span>
      <span className="stat-main">
        <span className="stat-value">
          <AnimatedNumber value={value} format={format} />
        </span>
        <span className="stat-label">{label}</span>
      </span>
      {hint && <span className="stat-hint">{hint}</span>}
    </motion.button>
  );
}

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
}) {
  const { kindColors } = useTheme();
  const [kindFilter, setKindFilter] = useState<string>('all');
  const [subjectFilter, setSubjectFilter] = useState<string>('all');
  const [checked, setChecked] = useState<Set<number>>(() => new Set());
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [dragOver, setDragOver] = useState(false);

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
    const tokens = matchKey(query).split(' ').filter(Boolean);
    if (tokens.length) {
      rows = rows.filter((f) => {
        const haystack = matchKey(
          [
            f.originalName,
            f.subjectName ?? '',
            f.kind ?? '',
            f.note ?? '',
            (f.tags ?? []).join(' '),
            f.chapter != null ? `${t.chapter} ${f.chapter}` : '',
            f.lesson != null ? `${t.lesson} ${f.lesson}` : '',
            f.schoolYear ?? '',
          ].join(' '),
        );
        return tokens.every((tok) => haystack.includes(tok));
      });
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
  }, [files, view, kindFilter, subjectFilter, query, t, sortKey, fa]);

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
    const ids = files
      .filter((f) => f.issue.duplicateIds.length > 0)
      .map((f) => f.id);
    setChecked(new Set(ids));
  };

  const handleDockDelete = async (): Promise<void> => {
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
      className={`library-wrap ${dragOver ? 'is-dragover' : ''}`}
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
      {dragOver && (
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
          <StatCard
            icon="file-text"
            label={t.totalFiles}
            value={summary.total}
            format={(n: number) => formatCount(n, fa)}
            delay={0}
          />
          <StatCard
            icon="book-open"
            label={t.totalSubjects}
            value={summary.subjects.length}
            format={(n: number) => formatCount(n, fa)}
            delay={0.06}
          />
          <StatCard
            icon="circle-help"
            label={t.navUnclassified}
            value={summary.unclassified}
            format={(n: number) => formatCount(n, fa)}
            hint={t.statsHint}
            onClick={() => onNavigate('unclassified')}
            delay={0.12}
          />
          <StatCard
            icon="copy"
            label={t.wastedBytes}
            value={summary.dupWastedBytes}
            format={(n: number) => formatSize(n, fa)}
            delay={0.18}
          />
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
              className="dock-btn danger"
              onClick={() => void handleDockDelete()}
            >
              <Icon name="trash-2" size={15} />
              {t.deleteToTrash}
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
                setChecked(new Set([menuFile.id, ...menuFile.issue.duplicateIds]));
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
