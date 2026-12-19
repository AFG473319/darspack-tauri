// Trash (زباله): deleted files wait here with their metadata sidecars.
//
// Everything is actionable: per-row restore, multi-select with restore
// or permanent purge of the selection, and clear-all (empty trash).
// Permanent operations always ask twice (the button arms itself first).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import { KindBadge } from './ui';
import { formatSize, formatDateJalali, formatCount } from '../lib/format';
import { checkedAfterBatch, checkedPresent } from '../lib/selection';
import type { Strings } from '../i18n';
import type { BatchOutcome, TrashEntry } from '../lib/types';

const PAGE_SIZE = 100;

export default function TrashScreen({
  t,
  fa,
  entries,
  loadError = '',
  onRetry,
  onRestore,
  onPurge,
  onEmpty,
  operationBusy = false,
}: {
  t: Strings;
  fa: boolean;
  entries: TrashEntry[] | null;
  loadError?: string;
  onRetry?: () => void;
  /** Batch outcome with the failed trash names, or null when refused. */
  onRestore: (trashNames: string[]) => Promise<BatchOutcome | null>;
  onPurge: (trashNames: string[]) => Promise<BatchOutcome | null>;
  onEmpty: () => Promise<BatchOutcome | null>;
  /** A shell-level operation is running; mutating controls stay off. */
  operationBusy?: boolean;
}) {
  const [checked, setChecked] = useState<Set<string>>(() => new Set());
  const [confirmEmpty, setConfirmEmpty] = useState(false);
  const [confirmPurge, setConfirmPurge] = useState(false);
  const [localBusy, setLocalBusy] = useState(false);
  const busy = localBusy || operationBusy;
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);

  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
  }, [entries]);
  const purgeTimer = useRef<number | undefined>(undefined);
  const emptyTimer = useRef<number | undefined>(undefined);

  const clearConfirmTimers = useCallback((): void => {
    if (purgeTimer.current) window.clearTimeout(purgeTimer.current);
    if (emptyTimer.current) window.clearTimeout(emptyTimer.current);
    purgeTimer.current = undefined;
    emptyTimer.current = undefined;
  }, []);

  const resetConfirmations = useCallback((): void => {
    clearConfirmTimers();
    setConfirmPurge(false);
    setConfirmEmpty(false);
  }, [clearConfirmTimers]);

  useEffect(() => {
    return () => clearConfirmTimers();
  }, [clearConfirmTimers]);

  // An armed confirmation only covers the selection and entries it was
  // armed for; changing either one disarms both confirmations.
  useEffect(() => {
    resetConfirmations();
  }, [checked, entries, resetConfirmations]);

  // Checked names always refer to the entries on screen: a name that
  // left the trash is dropped, so a later return of the same name is
  // not checked invisibly.
  useEffect(() => {
    setChecked((prev) => {
      if (!entries || prev.size === 0) return prev;
      const names = checkedPresent(
        prev,
        entries.map((entry) => entry.trashName),
      );
      return names.length === prev.size ? prev : new Set(names);
    });
  }, [entries]);

  const armPurge = (): void => {
    if (purgeTimer.current) window.clearTimeout(purgeTimer.current);
    setConfirmPurge(true);
    purgeTimer.current = window.setTimeout(() => {
      purgeTimer.current = undefined;
      setConfirmPurge(false);
    }, 3000);
  };

  const armEmpty = (): void => {
    if (emptyTimer.current) window.clearTimeout(emptyTimer.current);
    setConfirmEmpty(true);
    emptyTimer.current = window.setTimeout(() => {
      emptyTimer.current = undefined;
      setConfirmEmpty(false);
    }, 3000);
  };

  const selectedNames = useMemo<string[]>(() => {
    if (!entries) return [];
    return entries.filter((e) => checked.has(e.trashName)).map((e) => e.trashName);
  }, [entries, checked]);

  const toggleCheck = (trashName: string): void => {
    if (busy) return;
    resetConfirmations();
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(trashName)) next.delete(trashName);
      else next.add(trashName);
      return next;
    });
  };

  // After a batch, keep only the names that failed checked, so a retry
  // sends exactly those instead of repeating work that already
  // succeeded; a run with no failures clears the selection.
  const runBusy = async (fn: () => Promise<BatchOutcome | null>): Promise<void> => {
    setLocalBusy(true);
    try {
      const outcome = await fn();
      if (!outcome) return;
      if (outcome.failed.length === 0) {
        setChecked(new Set());
        resetConfirmations();
      } else {
        setChecked(
          (prev) =>
            new Set(checkedAfterBatch(prev, outcome.failed.map((failure) => failure.name))),
        );
        resetConfirmations();
      }
    } finally {
      setLocalBusy(false);
    }
  };

  const handleEmptyClick = (): void => {
    if (busy) return;
    if (!confirmEmpty) {
      armEmpty();
      return;
    }
    if (emptyTimer.current) window.clearTimeout(emptyTimer.current);
    emptyTimer.current = undefined;
    void runBusy(onEmpty);
  };

  const handlePurgeClick = (): void => {
    if (busy) return;
    if (!confirmPurge) {
      armPurge();
      return;
    }
    if (purgeTimer.current) window.clearTimeout(purgeTimer.current);
    purgeTimer.current = undefined;
    void runBusy(() => onPurge(selectedNames));
  };

  if (loadError) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.trashTitle}</h1>
        <div className="error-card">
          <span className="error-icon">
            <Icon name="triangle-alert" size={26} />
          </span>
          <h2>{t.trashLoadErrorTitle}</h2>
          <p className="mono" dir="auto">
            {loadError}
          </p>
          {onRetry && (
            <button type="button" className="btn btn-primary" onClick={onRetry}>
              <Icon name="refresh-cw" size={16} />
              {t.retry}
            </button>
          )}
        </div>
      </div>
    );
  }

  if (!entries) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.trashTitle}</h1>
        <div className="skeleton-list" aria-hidden="true">
          {[0, 1, 2].map((i) => (
            <div key={i} className="skeleton-row" />
          ))}
        </div>
      </div>
    );
  }

  if (entries.length === 0) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.trashTitle}</h1>
        <div className="empty-box">
          <span className="empty-box-icon">
            <Icon name="trash-2" size={28} />
          </span>
          <h2>{t.trashEmptyTitle}</h2>
          <p>{t.trashEmptyBody}</p>
        </div>
      </div>
    );
  }

  return (
    <div className="screen-pad">
      <div className="trash-head-actions">
        <h1 className="screen-title" style={{ flex: 1 }}>{t.trashTitle}</h1>
        <button
          type="button"
          className={`btn btn-danger ${confirmEmpty ? 'armed' : ''}`}
          onClick={handleEmptyClick}
          disabled={busy}
        >
          <Icon name="trash-2" size={16} />
          {confirmEmpty ? `${t.confirmAction} ${t.emptyTrash}` : t.emptyTrash}
        </button>
      </div>

      <ul className="trash-rows">
        {entries.slice(0, visibleCount).map((entry) => {
          const isChecked = checked.has(entry.trashName);
          return (
            <li key={entry.trashName} className="trash-row">
              <div className="trash-row1">
                <button
                  type="button"
                  className={`row-check ${isChecked ? 'on' : ''}`}
                  aria-label={`${t.selected}: ${entry.originalName}`}
                  aria-pressed={isChecked}
                  disabled={busy}
                  onClick={() => toggleCheck(entry.trashName)}
                >
                  {isChecked && (
                    <span className="row-check-box">
                      <Icon name="check" size={13} />
                    </span>
                  )}
                </button>
                <span className="trash-row1-main">
                  <span className="trash-row-name">
                    <bdi>{entry.originalName}</bdi>
                  </span>
                  <span className="trash-row-meta">
                    {entry.subjectName && <span>{entry.subjectName}</span>}
                    {entry.kind && <KindBadge kind={entry.kind} />}
                    <span dir="ltr">{formatSize(entry.sizeBytes, fa)}</span>
                    {entry.deletedAt && (
                      <span>
                        {t.deletedAt}: {formatDateJalali(entry.deletedAt, fa)}
                      </span>
                    )}
                  </span>
                </span>
                <button
                  type="button"
                  className="icon-btn"
                  title={t.restoreFromTrash}
                  aria-label={t.restoreFromTrash}
                  disabled={busy}
                  onClick={() => void runBusy(() => onRestore([entry.trashName]))}
                >
                  <Icon name="rotate-ccw" size={15} />
                  <span>{t.restoreFromTrash}</span>
                </button>
              </div>
            </li>
          );
        })}
      </ul>
      {visibleCount < entries.length && (
        <div className="list-foot">
          <button
            type="button"
            className="btn btn-ghost"
            disabled={busy}
            onClick={() => setVisibleCount((c) => c + PAGE_SIZE)}
          >
            {t.showMore}
          </button>
        </div>
      )}

      <AnimatePresence>
        {selectedNames.length > 0 && (
          <motion.div
            className="selection-dock"
            initial={{ y: 24, opacity: 0 }}
            animate={{ y: 0, opacity: 1 }}
            exit={{ y: 16, opacity: 0 }}
            transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
          >
            <span className="dock-count">
              {formatCount(selectedNames.length, fa)} {t.selected}
            </span>
            <button
              type="button"
              className="dock-btn"
              disabled={busy}
              onClick={() => void runBusy(() => onRestore(selectedNames))}
            >
              <Icon name="rotate-ccw" size={15} />
              {t.restoreFromTrash}
            </button>
            <button
              type="button"
              className={`dock-btn danger ${confirmPurge ? 'armed' : ''}`}
              disabled={busy}
              onClick={handlePurgeClick}
            >
              <Icon name="trash-2" size={15} />
              {confirmPurge ? `${t.confirmAction} ${t.purgeForever}` : t.purgeForever}
            </button>
            <button
              type="button"
              className="dock-btn"
              disabled={busy}
              onClick={() => {
                resetConfirmations();
                setChecked(new Set());
              }}
            >
              <Icon name="x" size={15} />
              {t.clearSelection}
            </button>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
