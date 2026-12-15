// Trash (زباله): deleted files wait here with their metadata sidecars.
//
// Everything is actionable: per-row restore, multi-select with restore
// or permanent purge of the selection, and clear-all (empty trash).
// Permanent operations always ask twice (the button arms itself first).
import { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import { KindBadge } from './ui';
import { formatSize, formatDateJalali, formatCount } from '../lib/format';
import type { Strings } from '../i18n';
import type { TrashEntry } from '../lib/types';

export default function TrashScreen({
  t,
  fa,
  entries,
  loadError = '',
  onRetry,
  onRestore,
  onPurge,
  onEmpty,
}: {
  t: Strings;
  fa: boolean;
  entries: TrashEntry[] | null;
  loadError?: string;
  onRetry?: () => void;
  onRestore: (trashNames: string[]) => Promise<void>;
  onPurge: (trashNames: string[]) => Promise<void>;
  onEmpty: () => Promise<void>;
}) {
  const [checked, setChecked] = useState<Set<string>>(() => new Set());
  const [confirmEmpty, setConfirmEmpty] = useState(false);
  const [confirmPurge, setConfirmPurge] = useState(false);
  const [busy, setBusy] = useState(false);
  const timers = useRef<number[]>([]);

  useEffect(() => {
    const list = timers.current;
    return () => list.forEach((id) => window.clearTimeout(id));
  }, []);

  const armThen = (setter: (v: boolean) => void): void => {
    setter(true);
    timers.current.push(window.setTimeout(() => setter(false), 3000));
  };

  const selectedNames = useMemo<string[]>(() => {
    if (!entries) return [];
    return entries.filter((e) => checked.has(e.trashName)).map((e) => e.trashName);
  }, [entries, checked]);

  const toggleCheck = (trashName: string): void => {
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(trashName)) next.delete(trashName);
      else next.add(trashName);
      return next;
    });
  };

  const runBusy = async (fn: () => Promise<void>): Promise<void> => {
    setBusy(true);
    try {
      await fn();
      setChecked(new Set());
      setConfirmEmpty(false);
      setConfirmPurge(false);
    } finally {
      setBusy(false);
    }
  };

  const handleEmptyClick = (): void => {
    if (!confirmEmpty) {
      armThen(setConfirmEmpty);
      return;
    }
    void runBusy(onEmpty);
  };

  const handlePurgeClick = (): void => {
    if (!confirmPurge) {
      armThen(setConfirmPurge);
      return;
    }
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
        <motion.div
          className="empty-box"
          initial={{ opacity: 0, y: 16 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ type: 'spring', stiffness: 280, damping: 28 }}
        >
          <motion.span
            className="empty-box-icon"
            animate={{ rotate: [-3, 3, -3] }}
            transition={{ duration: 4.5, repeat: Infinity, ease: 'easeInOut' }}
          >
            <Icon name="trash-2" size={34} />
          </motion.span>
          <h2>{t.trashEmptyTitle}</h2>
          <p>{t.trashEmptyBody}</p>
        </motion.div>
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
        {entries.map((entry, i) => {
          const isChecked = checked.has(entry.trashName);
          return (
            <motion.li
              key={entry.trashName}
              className="trash-row"
              initial={{ opacity: 0, y: 12 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ delay: i * 0.05 }}
            >
              <div className="trash-row1">
                <button
                  type="button"
                  className={`row-check ${isChecked ? 'on' : ''}`}
                  aria-label={t.selected}
                  onClick={() => toggleCheck(entry.trashName)}
                >
                  {isChecked && (
                    <motion.span
                      className="row-check-box"
                      initial={{ scale: 0.4, opacity: 0 }}
                      animate={{ scale: 1, opacity: 1 }}
                      transition={{ type: 'spring', stiffness: 600, damping: 24 }}
                    >
                      <Icon name="check" size={13} />
                    </motion.span>
                  )}
                </button>
                <span className="trash-row1-main">
                  <span className="trash-row-name">{entry.originalName}</span>
                  <span className="trash-row-meta">
                    {entry.subjectName && <span>{entry.subjectName}</span>}
                    {entry.kind && <KindBadge kind={entry.kind} />}
                    <span>{formatSize(entry.sizeBytes, fa)}</span>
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
                  <Icon name="rotate-ccw" size={17} />
                </button>
              </div>
            </motion.li>
          );
        })}
      </ul>

      <AnimatePresence>
        {selectedNames.length > 0 && (
          <motion.div
            className="selection-dock"
            initial={{ y: 80, opacity: 0, scale: 0.95 }}
            animate={{ y: 0, opacity: 1, scale: 1 }}
            exit={{ y: 80, opacity: 0, scale: 0.95 }}
            transition={{ type: 'spring', stiffness: 340, damping: 30 }}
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
                setChecked(new Set());
                setConfirmPurge(false);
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
