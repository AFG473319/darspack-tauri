// The library: stat cards, search + filters, the ruled file list,
// selection dock, and the detail inspector.
import { useEffect, useMemo, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import FileRow from './FileRow';
import DetailPane from './DetailPane';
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
  ViewId,
} from '../lib/types';

const PAGE_SIZE = 100;

const listVariants = {
  show: { transition: { staggerChildren: 0.035 } },
};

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

export default function LibraryScreen({
  t,
  fa,
  view,
  files,
  summary,
  detailFile,
  onOpenFile,
  onCloseDetail,
  onSaveMeta,
  onJumpToFile,
  onNavigate,
  query,
  setQuery,
}: {
  t: Strings;
  fa: boolean;
  view: ViewId;
  files: LibraryFile[];
  summary: LibrarySummary | null;
  detailFile: LibraryFile | null;
  onOpenFile: (file: LibraryFile) => void;
  onCloseDetail: () => void;
  onSaveMeta: (payload: UpdateFileMetaPayload) => Promise<LibraryFile>;
  onJumpToFile: (id: number) => void;
  onNavigate: (v: ViewId) => void;
  query: string;
  setQuery: (q: string) => void;
}) {
  const { kindColors } = useTheme();
  const [kindFilter, setKindFilter] = useState<string>('all');
  const [subjectFilter, setSubjectFilter] = useState<string>('all');
  const [checked, setChecked] = useState<Set<number>>(() => new Set());
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);

  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
  }, [query, kindFilter, subjectFilter, view]);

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
    return rows;
  }, [files, view, kindFilter, subjectFilter, query, t]);

  const visible = filtered.slice(0, visibleCount);

  const toggleCheck = (id: number): void => {
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const selectDuplicates = (): void => {
    const ids = files
      .filter((f) => f.issue.duplicateIds.length > 0)
      .map((f) => f.id);
    setChecked(new Set(ids));
  };

  const title = view === 'unclassified' ? t.navUnclassified : t.allFiles;

  return (
    <div className="library-wrap">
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

          <label className="subject-select">
            <span className="sr-only">{t.subject}</span>
            <select
              value={subjectFilter}
              onChange={(e) => setSubjectFilter(e.target.value)}
              aria-label={t.subject}
            >
              <option value="all">{t.allFiles}</option>
              <option value="unclassified">{t.noSubject}</option>
              {(summary?.subjects ?? []).map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name} ({fa ? persianDigits(s.count) : s.count})
                </option>
              ))}
            </select>
            <Icon name="chevron-down" size={15} />
          </label>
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
          <motion.ul
            className="file-rows"
            variants={listVariants}
            initial="hidden"
            animate="show"
          >
            <AnimatePresence>
              {visible.map((file) => (
                <FileRow
                  key={file.id}
                  file={file}
                  t={t}
                  fa={fa}
                  checked={checked.has(file.id)}
                  active={detailFile?.id === file.id}
                  onToggleCheck={toggleCheck}
                  onOpen={onOpenFile}
                />
              ))}
            </AnimatePresence>
          </motion.ul>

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
            onSave={onSaveMeta}
            onJump={onJumpToFile}
            allFiles={files}
          />
        )}
      </AnimatePresence>
    </div>
  );
}
