// Export a درس‌پک package (خروجی بسته): the whole library, or an exam
// revision pack (بسته‌ی شب امتحان) filtered by subject and kind with a
// per-file checklist. The save dialog opens after confirming here.
import { useEffect, useMemo, useRef, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindTile, Modal } from './ui';
import SubjectSelect from './SubjectSelect';
import { KINDS } from '../theme';
import { formatCount } from '../lib/format';
import type { Strings } from '../i18n';
import type { FileKind, LibraryFile, SubjectCount } from '../lib/types';

type Mode = 'all' | 'exam';

const DEFAULT_EXAM_KINDS: FileKind[] = ['جزوه', 'نمونه‌سوال', 'کاربرگ'];
const EXAM_PAGE_SIZE = 25;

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
  const initialCheckedRef = useRef<Set<number>>(new Set(examChecked));
  const seededKindsRef = useRef<Set<FileKind>>(new Set(DEFAULT_EXAM_KINDS));
  const [visibleCount, setVisibleCount] = useState(EXAM_PAGE_SIZE);

  useEffect(() => {
    setVisibleCount(EXAM_PAGE_SIZE);
  }, [mode, examSubject, examKinds]);

  const sameIds = (a: Set<number>, b: Set<number>): boolean =>
    a.size === b.size && [...a].every((id) => b.has(id));
  const sameKinds = (a: Set<FileKind>, b: Set<FileKind>): boolean =>
    a.size === b.size && [...a].every((k) => b.has(k));

  const dirty =
    mode !== 'all' ||
    examSubject !== 'all' ||
    !sameKinds(examKinds, new Set(DEFAULT_EXAM_KINDS)) ||
    !sameIds(examChecked, initialCheckedRef.current);

  const requestClose = (): void => {
    if (saving) return;
    if (dirty && !window.confirm(t.discardChanges)) return;
    onClose();
  };

  const filtered = useMemo<LibraryFile[]>(
    () =>
      files.filter(
        (f) =>
          (examSubject === 'all' || f.subjectName === examSubject) &&
          examKinds.has(f.kind ?? 'سایر'),
      ),
    [files, examSubject, examKinds],
  );

  // Kind/subject filters only change which rows are visible. Checked
  // ids hidden by a filter stay checked (so toggling a kind back on
  // restores its rows as they were) but `exportIds` intersects with
  // the filtered rows, so a hidden id is never exported.

  const exportIds = useMemo<number[]>(() => {
    if (mode === 'all') return files.map((f) => f.id);
    return filtered.filter((f) => examChecked.has(f.id)).map((f) => f.id);
  }, [mode, files, filtered, examChecked]);

  const toggleKind = (k: FileKind): void => {
    const enabling = !examKinds.has(k);
    setExamKinds((prev) => {
      const next = new Set(prev);
      if (next.has(k)) next.delete(k);
      else next.add(k);
      return next;
    });
    if (enabling && !seededKindsRef.current.has(k)) {
      seededKindsRef.current.add(k);
      const ids = files
        .filter((f) => (f.kind ?? 'سایر') === k)
        .map((f) => f.id);
      setExamChecked((prev) => {
        const next = new Set(prev);
        for (const id of ids) next.add(id);
        return next;
      });
    }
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
    <Modal
      label={t.makePackage}
      onClose={onClose}
      saving={saving}
      dirty={dirty}
      discardConfirm={t.discardChanges}
      style={{ width: 'min(40rem, 94vw)' }}
    >
        <div className="modal-head">
          <h2 className="modal-title">{t.makePackage}</h2>
          <p className="modal-sub">
            {formatCount(exportIds.length, fa)} {t.totalFiles}
          </p>
        </div>

        <div className="modal-body">
          <fieldset disabled={saving}>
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
                {filtered.slice(0, visibleCount).map((file) => (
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
              {filtered.length > visibleCount && (
                <div className="list-foot">
                  <span>
                    {t.showing} {formatCount(visibleCount, fa)} {t.of}{' '}
                    {formatCount(filtered.length, fa)}
                  </span>
                  <button
                    type="button"
                    className="btn btn-ghost"
                    onClick={() => setVisibleCount((c) => c + EXAM_PAGE_SIZE)}
                  >
                    {t.showMore}
                  </button>
                </div>
              )}
            </>
          )}
          </fieldset>
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-ghost" onClick={requestClose} disabled={saving}>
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
    </Modal>
  );
}
