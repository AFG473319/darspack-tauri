// Export a درس‌پک package (خروجی بسته): the whole library, or an exam
// revision pack (بسته‌ی شب امتحان) filtered by subject and kind with a
// per-file checklist. The save dialog opens after confirming here.
import { useEffect, useMemo, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindTile } from './ui';
import SubjectSelect from './SubjectSelect';
import { KINDS } from '../theme';
import { formatCount } from '../lib/format';
import type { Strings } from '../i18n';
import type { FileKind, LibraryFile, SubjectCount } from '../lib/types';

type Mode = 'all' | 'exam';

const DEFAULT_EXAM_KINDS: FileKind[] = ['جزوه', 'نمونه‌سوال', 'کاربرگ'];

export default function PackageModal({
  t,
  fa,
  files,
  subjects,
  onClose,
  onExport,
}: {
  t: Strings;
  fa: boolean;
  files: LibraryFile[];
  subjects: SubjectCount[];
  onClose: () => void;
  onExport: (ids: number[]) => Promise<boolean>;
}) {
  const [mode, setMode] = useState<Mode>('all');
  const [examSubject, setExamSubject] = useState<string>('all');
  const [examKinds, setExamKinds] = useState<Set<FileKind>>(
    () => new Set<FileKind>(DEFAULT_EXAM_KINDS),
  );
  const [examChecked, setExamChecked] = useState<Set<number>>(() => {
    const kinds = new Set<FileKind>(DEFAULT_EXAM_KINDS);
    return new Set(
      files.filter((f) => kinds.has(f.kind ?? 'سایر')).map((f) => f.id),
    );
  });
  const [saving, setSaving] = useState(false);

  const filtered = useMemo<LibraryFile[]>(
    () =>
      files.filter(
        (f) =>
          (examSubject === 'all' || f.subjectName === examSubject) &&
          examKinds.has(f.kind ?? 'سایر'),
      ),
    [files, examSubject, examKinds],
  );

  // The checklist only ever covers the filtered rows, so ids hidden by
  // the subject/kind filters are dropped from the checked set as soon
  // as the filters change and can never be exported.
  useEffect(() => {
    const visibleIds = new Set(filtered.map((f) => f.id));
    setExamChecked((prev) => {
      let changed = false;
      const next = new Set<number>();
      for (const id of prev) {
        if (visibleIds.has(id)) next.add(id);
        else changed = true;
      }
      return changed ? next : prev;
    });
  }, [filtered]);

  const exportIds = useMemo<number[]>(() => {
    if (mode === 'all') return files.map((f) => f.id);
    return filtered.filter((f) => examChecked.has(f.id)).map((f) => f.id);
  }, [mode, files, filtered, examChecked]);

  const toggleKind = (k: FileKind): void => {
    setExamKinds((prev) => {
      const next = new Set(prev);
      if (next.has(k)) next.delete(k);
      else next.add(k);
      return next;
    });
  };

  const toggleChecked = (id: number): void => {
    setExamChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleExport = async (): Promise<void> => {
    setSaving(true);
    try {
      const ok = await onExport(exportIds);
      if (ok) {
        onClose();
      } else {
        setSaving(false);
      }
    } catch {
      setSaving(false);
    }
  };

  return (
    <motion.div
      className="modal-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label={t.makePackage}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(40rem, 94vw)' }}
        initial={{ opacity: 0, y: 10, scale: 0.985 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 6, scale: 0.99 }}
        transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.makePackage}</h2>
          <p className="modal-sub">
            {formatCount(exportIds.length, fa)} {t.totalFiles}
          </p>
        </div>

        <div className="modal-body">
          <div className="segmented" role="radiogroup" aria-label={t.makePackage} style={{ marginBottom: '1.1rem' }}>
            <button
              type="button"
              role="radio"
              aria-checked={mode === 'all'}
              className={`segmented-item ${mode === 'all' ? 'on' : ''}`}
              onClick={() => setMode('all')}
            >
              {mode === 'all' && (
                <motion.span
                  layoutId="pkg-mode-pill"
                  className="segmented-pill"
                  transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
                />
              )}
              <span className="segmented-label">{t.allFiles}</span>
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={mode === 'exam'}
              className={`segmented-item ${mode === 'exam' ? 'on' : ''}`}
              onClick={() => setMode('exam')}
            >
              {mode === 'exam' && (
                <motion.span
                  layoutId="pkg-mode-pill"
                  className="segmented-pill"
                  transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
                />
              )}
              <span className="segmented-label">{t.examPack}</span>
            </button>
          </div>

          {mode === 'exam' && (
            <>
              <div className="filter-row" style={{ marginBottom: '0.9rem' }}>
                <SubjectSelect
                  options={[
                    { value: 'all', label: t.allFiles },
                    ...subjects.map((s) => ({ value: s.name, label: s.name })),
                  ]}
                  value={examSubject}
                  onChange={setExamSubject}
                  ariaLabel={t.subject}
                />
                <div className="chip-row" role="group" aria-label={t.kind}>
                  {KINDS.map((k) => (
                    <button
                      key={k}
                      type="button"
                      className={`chip ${examKinds.has(k) ? 'on' : ''}`}
                      aria-pressed={examKinds.has(k)}
                      onClick={() => toggleKind(k)}
                    >
                      {k}
                    </button>
                  ))}
                </div>
              </div>

              <div className="review-list">
                {filtered.map((file) => (
                  <div key={file.id} className="review-row">
                    <div className="review-row-head">
                      <input
                        type="checkbox"
                        className="bulk-check"
                        checked={examChecked.has(file.id)}
                        onChange={() => toggleChecked(file.id)}
                        aria-label={file.originalName}
                      />
                      <KindTile kind={file.kind ?? 'سایر'} size={32} />
                      <span className="review-row-name" title={file.originalName}>
                        <bdi>{file.originalName}</bdi>
                      </span>
                      <span className="row-meta">
                        {file.subjectName ?? t.noSubject}
                      </span>
                    </div>
                  </div>
                ))}
                {filtered.length === 0 && (
                  <p className="modal-sub">{t.noResults}</p>
                )}
              </div>
            </>
          )}
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-ghost" onClick={onClose} disabled={saving}>
            {t.later}
          </button>
          <motion.button
            type="button"
            className="btn btn-primary"
            onClick={() => void handleExport()}
            disabled={saving || exportIds.length === 0}
          >
            <Icon name="package" size={16} />
            {saving ? t.saving : t.makePackage}
          </motion.button>
        </div>
      </motion.div>
    </motion.div>
  );
}
