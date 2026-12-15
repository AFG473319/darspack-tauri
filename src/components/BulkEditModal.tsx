// Bulk classify (دسته‌بندی گروهی): apply the enabled fields to every
// selected file at once. Only fields whose checkbox is on are applied;
// everything else keeps each file's current value.
import { useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import SubjectField from './SubjectField';
import { KINDS } from '../theme';
import { latinDigits, persianDigits } from '../lib/normalize';
import { errorMessage, type SaveFailure } from '../lib/sequential-save';
import type { Strings } from '../i18n';
import type { FileKind } from '../lib/types';

export type BulkFields = {
  subjectName?: string;
  chapter?: number | null;
  lesson?: number | null;
  kind?: FileKind;
  schoolYear?: string | null;
  tags?: string[];
};

function parsePositiveInt(text: string): number | null {
  const digits = latinDigits(text).trim();
  if (!digits) return null;
  const n = Number.parseInt(digits, 10);
  return Number.isFinite(n) && n > 0 ? n : null;
}

function parseTags(text: string): string[] {
  return String(text ?? '')
    .split(/[,،؛\n]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export default function BulkEditModal({
  t,
  fa,
  count,
  subjects,
  onClose,
  onApply,
}: {
  t: Strings;
  fa: boolean;
  count: number;
  subjects: string[];
  onClose: () => void;
  onApply: (fields: BulkFields) => Promise<SaveFailure[]>;
}) {
  const [useSubject, setUseSubject] = useState(false);
  const [subject, setSubject] = useState('');
  const [useChapter, setUseChapter] = useState(false);
  const [chapter, setChapter] = useState('');
  const [useLesson, setUseLesson] = useState(false);
  const [lesson, setLesson] = useState('');
  const [useKind, setUseKind] = useState(false);
  const [kind, setKind] = useState<FileKind>('جزوه');
  const [useYear, setUseYear] = useState(false);
  const [year, setYear] = useState('');
  const [useTags, setUseTags] = useState(false);
  const [tagsText, setTagsText] = useState('');
  const [saving, setSaving] = useState(false);
  const [saveErrors, setSaveErrors] = useState<SaveFailure[]>([]);

  const handleApply = async (): Promise<void> => {
    setSaving(true);
    setSaveErrors([]);
    try {
      const fields: BulkFields = {};
      if (useSubject) fields.subjectName = subject.trim();
      if (useChapter) fields.chapter = parsePositiveInt(chapter);
      if (useLesson) fields.lesson = parsePositiveInt(lesson);
      if (useKind) fields.kind = kind;
      if (useYear) fields.schoolYear = year.trim() || null;
      if (useTags) fields.tags = parseTags(tagsText);
      const failures = await onApply(fields);
      if (failures.length > 0) {
        setSaveErrors(failures);
        setSaving(false);
      }
      // With no failures the parent closes the dialog.
    } catch (e) {
      setSaveErrors([{ id: 0, name: '', message: errorMessage(e) }]);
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
      aria-label={t.bulkClassify}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(34rem, 94vw)' }}
        initial={{ opacity: 0, y: 24, scale: 0.97 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 12, scale: 0.98 }}
        transition={{ type: 'spring', stiffness: 320, damping: 30 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.bulkClassify}</h2>
          <p className="modal-sub">
            {fa ? persianDigits(count) : count} {t.selected}
          </p>
        </div>

        <div className="modal-body">
          {saveErrors.length > 0 && (
            <div className="flag-box flag-box-conflict" style={{ marginTop: 0, marginBottom: '1rem' }} role="alert">
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.saveFailedTitle}
              </div>
              {saveErrors.map((failure) => (
                <p key={`${failure.id}-${failure.name}`}>
                  {failure.name ? `${failure.name} — ${failure.message}` : failure.message}
                </p>
              ))}
            </div>
          )}
          <div className="bulk-fields">
            <div className="bulk-field">
              <label className="bulk-field-head">
                <input
                  type="checkbox"
                  className="bulk-check"
                  checked={useSubject}
                  onChange={(e) => setUseSubject(e.target.checked)}
                />
                {t.subject}
              </label>
              <SubjectField
                label={t.subject}
                value={subject}
                onChange={setSubject}
                subjects={subjects}
                placeholder={t.subjectPlaceholder}
              />
            </div>

            <div className="field-row">
              <div className="bulk-field">
                <label className="bulk-field-head">
                  <input
                    type="checkbox"
                    className="bulk-check"
                    checked={useChapter}
                    onChange={(e) => setUseChapter(e.target.checked)}
                  />
                  {t.chapter}
                </label>
                <input
                  value={chapter}
                  disabled={!useChapter}
                  onChange={(e) => setChapter(e.target.value)}
                  inputMode="numeric"
                  placeholder="—"
                />
              </div>
              <div className="bulk-field">
                <label className="bulk-field-head">
                  <input
                    type="checkbox"
                    className="bulk-check"
                    checked={useLesson}
                    onChange={(e) => setUseLesson(e.target.checked)}
                  />
                  {t.lesson}
                </label>
                <input
                  value={lesson}
                  disabled={!useLesson}
                  onChange={(e) => setLesson(e.target.value)}
                  inputMode="numeric"
                  placeholder="—"
                />
              </div>
            </div>

            <div className="bulk-field">
              <label className="bulk-field-head">
                <input
                  type="checkbox"
                  className="bulk-check"
                  checked={useKind}
                  onChange={(e) => setUseKind(e.target.checked)}
                />
                {t.kind}
              </label>
              <div className="kind-chips">
                {KINDS.map((k) => (
                  <button
                    key={k}
                    type="button"
                    className={`kind-chip ${kind === k ? 'on' : ''}`}
                    disabled={!useKind}
                    onClick={() => setKind(k)}
                  >
                    {kind === k && (
                      <motion.span
                        layoutId="bulk-kind-pill"
                        className="kind-chip-pill"
                        transition={{ type: 'spring', stiffness: 500, damping: 38 }}
                      />
                    )}
                    <span className="kind-chip-label">{k}</span>
                  </button>
                ))}
              </div>
            </div>

            <div className="bulk-field">
              <label className="bulk-field-head">
                <input
                  type="checkbox"
                  className="bulk-check"
                  checked={useYear}
                  onChange={(e) => setUseYear(e.target.checked)}
                />
                {t.schoolYear}
              </label>
              <input
                value={year}
                disabled={!useYear}
                onChange={(e) => setYear(latinDigits(e.target.value))}
                placeholder="1405-1406"
                dir="ltr"
                style={{ textAlign: 'left', width: '100%' }}
              />
            </div>

            <div className="bulk-field">
              <label className="bulk-field-head">
                <input
                  type="checkbox"
                  className="bulk-check"
                  checked={useTags}
                  onChange={(e) => setUseTags(e.target.checked)}
                />
                {t.tags}
              </label>
              <input
                value={tagsText}
                disabled={!useTags}
                onChange={(e) => setTagsText(e.target.value)}
                placeholder={t.tagPlaceholder}
                style={{ width: '100%' }}
              />
            </div>
          </div>
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-ghost" onClick={onClose} disabled={saving}>
            {t.later}
          </button>
          <motion.button
            type="button"
            className="btn btn-primary"
            onClick={() => void handleApply()}
            disabled={saving}
            whileTap={{ scale: 0.97 }}
          >
            <Icon name="check" size={16} />
            {saving ? t.saving : t.applyToSelected}
          </motion.button>
        </div>
      </motion.div>
    </motion.div>
  );
}
