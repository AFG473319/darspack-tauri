// Classification review after import (دسته‌بندی فایل‌های تازه).
//
// The importer never stores a subject; this dialog is where the user
// confirms or fixes subject/chapter/lesson/kind per new file, pre-filled
// from the filename suggestion. Closing without saving leaves the files
// unclassified (visible under «بدون درس») — by design, never silently
// classified. Skipped duplicates and failed reads are reported here too.
import { useMemo, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindTile } from './ui';
import SubjectField from './SubjectField';
import { KINDS } from '../theme';
import { latinDigits } from '../lib/normalize';
import { errorMessage, type SaveFailure } from '../lib/sequential-save';
import type { Strings } from '../i18n';
import type {
  FileKind,
  ImportSuggestion,
  LibraryFile,
  SkippedDuplicate,
  SubjectCount,
  UpdateFileMetaPayload,
} from '../lib/types';

function parsePositiveInt(text: string): number | null {
  const digits = latinDigits(text).trim();
  if (!digits) return null;
  const n = Number.parseInt(digits, 10);
  return Number.isFinite(n) && n > 0 ? n : null;
}

type RowState = {
  subject: string;
  chapter: string;
  lesson: string;
  kind: FileKind;
};

export type ImportReviewItem = { file: LibraryFile; suggestion: ImportSuggestion };

export default function ImportReviewModal({
  t,
  items,
  skipped,
  failed,
  subjects,
  onClose,
  onSaveAll,
}: {
  t: Strings;
  items: ImportReviewItem[];
  skipped: SkippedDuplicate[];
  failed: string[];
  subjects: SubjectCount[];
  onClose: () => void;
  onSaveAll: (payloads: UpdateFileMetaPayload[]) => Promise<SaveFailure[]>;
}) {
  const [rows, setRows] = useState<Record<number, RowState>>(() => {
    const init: Record<number, RowState> = {};
    for (const { file, suggestion } of items) {
      init[file.id] = {
        subject: suggestion.subject ?? '',
        chapter:
          suggestion.chapter != null
            ? String(suggestion.chapter)
            : file.chapter != null
              ? String(file.chapter)
              : '',
        lesson:
          suggestion.lesson != null
            ? String(suggestion.lesson)
            : file.lesson != null
              ? String(file.lesson)
              : '',
        kind: suggestion.kind ?? file.kind ?? 'سایر',
      };
    }
    return init;
  });
  const [saving, setSaving] = useState(false);
  const [saveErrors, setSaveErrors] = useState<SaveFailure[]>([]);

  const subjectNames = useMemo<string[]>(() => {
    const names = subjects.map((s) => s.name);
    for (const { suggestion } of items) {
      if (suggestion.subject && !names.includes(suggestion.subject)) {
        names.push(suggestion.subject);
      }
    }
    return names;
  }, [subjects, items]);

  const patchRow = (id: number, patch: Partial<RowState>): void => {
    setRows((prev) => ({ ...prev, [id]: { ...prev[id], ...patch } }));
    setSaveErrors((prev) => prev.filter((failure) => failure.id !== id));
  };

  const handleSaveAll = async (): Promise<void> => {
    setSaving(true);
    setSaveErrors([]);
    try {
      const payloads: UpdateFileMetaPayload[] = items.map(({ file, suggestion }) => {
        const row = rows[file.id];
        return {
          fileId: file.id,
          subjectName: row.subject.trim(),
          chapter: parsePositiveInt(row.chapter),
          lesson: parsePositiveInt(row.lesson),
          kind: row.kind,
          schoolYear: file.schoolYear,
          note: file.note,
          tags: suggestion.tags.length ? suggestion.tags : file.tags,
        };
      });
      const failures = await onSaveAll(payloads);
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
      aria-label={t.importReviewTitle}
    >
      <motion.div
        className="modal-panel"
        initial={{ opacity: 0, y: 24, scale: 0.97 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 12, scale: 0.98 }}
        transition={{ type: 'spring', stiffness: 320, damping: 30 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.importReviewTitle}</h2>
          <p className="modal-sub">{t.importReviewHint}</p>
        </div>

        <div className="modal-body">
          {skipped.length > 0 && (
            <div className="flag-box flag-box-dup" style={{ marginTop: 0 }}>
              <div className="flag-box-title">
                <Icon name="copy" size={15} />
                {t.skippedTitle}
              </div>
              {skipped.map((s) => (
                <p key={s.name}>
                  {s.name} — {t.duplicate}: {s.duplicateOf}
                </p>
              ))}
            </div>
          )}
          {failed.length > 0 && (
            <div className="flag-box flag-box-conflict" style={{ marginTop: skipped.length ? '0.8rem' : 0 }}>
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.failedTitle}
              </div>
              {failed.map((name) => (
                <p key={name}>{name}</p>
              ))}
            </div>
          )}

          {saveErrors.length > 0 && (
            <div className="flag-box flag-box-conflict" style={{ marginTop: '0.8rem' }} role="alert">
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

          <div className="review-list" style={{ marginTop: '1rem' }}>
            {items.map(({ file, suggestion }) => {
              const row = rows[file.id];
              const bandLabel =
                suggestion.subjectConfidence === 'high'
                  ? t.confHigh
                  : suggestion.subjectConfidence === 'medium'
                    ? t.confMedium
                    : t.confLow;
              return (
                <motion.div
                  key={file.id}
                  className="review-row"
                  initial={{ opacity: 0, y: 10 }}
                  animate={{ opacity: 1, y: 0 }}
                >
                  <div className="review-row-head">
                    <KindTile kind={file.kind ?? 'سایر'} size={36} />
                    <span className="review-row-name" title={file.originalName}>
                      {file.originalName}
                    </span>
                  </div>

                  <div className="review-grid">
                    <SubjectField
                      label={t.subject}
                      value={row.subject}
                      onChange={(v) => patchRow(file.id, { subject: v })}
                      subjects={subjectNames}
                      placeholder={t.subjectPlaceholder}
                    />
                    <label className="field">
                      <span className="field-label">{t.chapter}</span>
                      <input
                        value={row.chapter}
                        onChange={(e) => patchRow(file.id, { chapter: e.target.value })}
                        inputMode="numeric"
                        placeholder="—"
                      />
                    </label>
                    <label className="field">
                      <span className="field-label">{t.lesson}</span>
                      <input
                        value={row.lesson}
                        onChange={(e) => patchRow(file.id, { lesson: e.target.value })}
                        inputMode="numeric"
                        placeholder="—"
                      />
                    </label>
                  </div>

                  {suggestion.source === 'content' && (
                    <p className="review-detect-hint">
                      <Icon name="sparkles" size={13} />
                      {t.detectHint} {bandLabel}
                    </p>
                  )}

                  <div className="kind-chips">
                    {KINDS.map((k) => (
                      <button
                        key={k}
                        type="button"
                        className={`kind-chip ${row.kind === k ? 'on' : ''}`}
                        onClick={() => patchRow(file.id, { kind: k })}
                      >
                        {row.kind === k && (
                          <motion.span
                            layoutId={`review-kind-${file.id}`}
                            className="kind-chip-pill"
                            transition={{ type: 'spring', stiffness: 500, damping: 38 }}
                          />
                        )}
                        <span className="kind-chip-label">{k}</span>
                      </button>
                    ))}
                  </div>
                </motion.div>
              );
            })}
          </div>
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-ghost" onClick={onClose} disabled={saving}>
            {t.later}
          </button>
          <motion.button
            type="button"
            className="btn btn-primary"
            onClick={() => void handleSaveAll()}
            disabled={saving}
            whileTap={{ scale: 0.97 }}
          >
            {saving ? t.saving : t.saveAll}
          </motion.button>
        </div>
      </motion.div>
    </motion.div>
  );
}
