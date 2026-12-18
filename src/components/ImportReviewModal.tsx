// Classification review after import (دسته‌بندی فایل‌های تازه).
//
// The importer never stores a subject; this dialog is where the user
// confirms or fixes subject/chapter/lesson/kind per new file, pre-filled
// from the filename suggestion. Closing without saving leaves the files
// unclassified (visible under «بدون درس») — by design, never silently
// classified. Skipped duplicates and failed reads are reported here too.
import { useEffect, useMemo, useRef, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindTile, Modal } from './ui';
import SubjectField from './SubjectField';
import { KINDS } from '../theme';
import { errorMessage, type SaveFailure } from '../lib/sequential-save';
import { parsePositiveIntField } from '../lib/metadata';
import { formatCount } from '../lib/format';
import type { Strings } from '../i18n';
import type {
  FileKind,
  ImportSuggestion,
  LibraryFile,
  SkippedDuplicate,
  SubjectCount,
  UpdateFileMetaPayload,
} from '../lib/types';

type RowState = {
  subject: string;
  chapter: string;
  lesson: string;
  kind: FileKind;
};

export type ImportReviewItem = { file: LibraryFile; suggestion: ImportSuggestion };

/** The pre-fill a row opens with, from its suggestion and record. */
function initialRowFor(item: ImportReviewItem): RowState {
  const { file, suggestion } = item;
  return {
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

/** A row differs from the pre-fill of the given item version. */
function rowIsDirty(row: RowState, item: ImportReviewItem): boolean {
  const base = initialRowFor(item);
  return (
    row.subject !== base.subject ||
    row.chapter !== base.chapter ||
    row.lesson !== base.lesson ||
    row.kind !== base.kind
  );
}

function sameRow(a: RowState, b: RowState): boolean {
  return (
    a.subject === b.subject &&
    a.chapter === b.chapter &&
    a.lesson === b.lesson &&
    a.kind === b.kind
  );
}

const SKIPPED_PATHS_SHOWN = 20;
const NOTICE_SHOWN = 20;
const REVIEW_PAGE_SIZE = 25;

export default function ImportReviewModal({
  t,
  fa,
  items,
  skipped,
  skippedPaths,
  failed,
  missingNotice = '',
  subjects,
  onClose,
  onSaveAll,
}: {
  t: Strings;
  fa: boolean;
  items: ImportReviewItem[];
  skipped: SkippedDuplicate[];
  skippedPaths: string[];
  failed: string[];
  missingNotice?: string;
  subjects: SubjectCount[];
  onClose: () => void;
  onSaveAll: (payloads: UpdateFileMetaPayload[]) => Promise<SaveFailure[]>;
}) {
  const [rows, setRows] = useState<Record<number, RowState>>(() => {
    const init: Record<number, RowState> = {};
    for (const item of items) {
      init[item.file.id] = initialRowFor(item);
    }
    return init;
  });
  const [saving, setSaving] = useState(false);
  const [saveErrors, setSaveErrors] = useState<SaveFailure[]>([]);
  const [visibleCount, setVisibleCount] = useState(REVIEW_PAGE_SIZE);

  const subjectNames = useMemo<string[]>(() => {
    const names = subjects.map((s) => s.name);
    for (const { suggestion } of items) {
      if (suggestion.subject && !names.includes(suggestion.subject)) {
        names.push(suggestion.subject);
      }
    }
    return names;
  }, [subjects, items]);

  // A row is dirty when it differs from the pre-fill it opened with.
  const dirty = items.some((item) => {
    const row = rows[item.file.id];
    return row ? rowIsDirty(row, item) : false;
  });

  // When the item list changes under the dialog, rows with no edits
  // of their own take the new pre-fill as their baseline; edited
  // rows keep their values. New items gain a row from their pre-fill.
  const prevItemsRef = useRef(items);
  useEffect(() => {
    const prev = prevItemsRef.current;
    if (prev === items) return;
    prevItemsRef.current = items;
    setVisibleCount(REVIEW_PAGE_SIZE);
    setRows((current) => {
      let next = current;
      for (const item of items) {
        const init = initialRowFor(item);
        const row = current[item.file.id];
        if (!row) {
          next = { ...next, [item.file.id]: init };
          continue;
        }
        if (sameRow(row, init)) continue;
        const old = prev.find((p) => p.file.id === item.file.id);
        if (old && rowIsDirty(row, old)) continue;
        next = { ...next, [item.file.id]: init };
      }
      return next;
    });
  }, [items]);

  const requestClose = (): void => {
    if (saving) return;
    if (dirty && !window.confirm(t.discardChanges)) return;
    onClose();
  };

  const patchRow = (id: number, patch: Partial<RowState>): void => {
    setRows((prev) => ({ ...prev, [id]: { ...prev[id], ...patch } }));
    setSaveErrors((prev) => prev.filter((failure) => failure.id !== id));
  };

  const handleSaveAll = async (): Promise<void> => {
    setSaving(true);
    setSaveErrors([]);
    try {
      const validationErrors: SaveFailure[] = [];
      const payloads: UpdateFileMetaPayload[] = [];
      for (const { file, suggestion } of items) {
        const row = rows[file.id] ?? initialRowFor({ file, suggestion });
        const parsedChapter = parsePositiveIntField(row.chapter);
        const parsedLesson = parsePositiveIntField(row.lesson);
        const messages: string[] = [];
        if (!parsedChapter.ok) messages.push(`${t.chapter} ${t.invalidPositiveInt}`);
        if (!parsedLesson.ok) messages.push(`${t.lesson} ${t.invalidPositiveInt}`);
        if (messages.length > 0) {
          validationErrors.push({
            id: file.id,
            name: file.originalName,
            message: messages.join('; '),
          });
          continue;
        }
        payloads.push({
          fileId: file.id,
          subjectName: row.subject.trim(),
          chapter: parsedChapter.ok ? parsedChapter.value : null,
          lesson: parsedLesson.ok ? parsedLesson.value : null,
          kind: row.kind,
          schoolYear: file.schoolYear,
          note: file.note,
          tags: suggestion.tags.length ? suggestion.tags : file.tags,
        });
      }
      if (validationErrors.length > 0) {
        setSaveErrors(validationErrors);
        setSaving(false);
        return;
      }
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
    <Modal
      label={t.importReviewTitle}
      onClose={onClose}
      saving={saving}
      dirty={dirty}
      discardConfirm={t.discardChanges}
    >
        <div className="modal-head">
          <h2 className="modal-title">{t.importReviewTitle}</h2>
          <p className="modal-sub">{t.importReviewHint}</p>
        </div>

        <div className="modal-body">
          <fieldset disabled={saving}>
          {missingNotice && (
            <div className="flag-box flag-box-warn" style={{ marginTop: 0 }} role="status">
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.failedTitle}
              </div>
              <p>{missingNotice}</p>
            </div>
          )}
          {skipped.length > 0 && (
            <div className="flag-box flag-box-dup" style={{ marginTop: 0 }}>
              <div className="flag-box-title">
                <Icon name="copy" size={15} />
                {t.skippedTitle}
              </div>
              {skipped.slice(0, NOTICE_SHOWN).map((s, i) => (
                <p key={`${s.name}-${i}`}>
                  {s.name} — {t.duplicate}: {s.duplicateOf}
                </p>
              ))}
              {skipped.length > NOTICE_SHOWN && (
                <p>+{skipped.length - NOTICE_SHOWN} {t.moreItems}</p>
              )}
            </div>
          )}
          {skippedPaths.length > 0 && (
            <div className="flag-box" style={{ marginTop: skipped.length ? '0.8rem' : 0 }}>
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.skippedPathsTitle}
              </div>
              {skippedPaths.slice(0, SKIPPED_PATHS_SHOWN).map((path, i) => (
                <p key={`${path}-${i}`} dir="auto">
                  <bdi>{path}</bdi>
                </p>
              ))}
              {skippedPaths.length > SKIPPED_PATHS_SHOWN && (
                <p>+{skippedPaths.length - SKIPPED_PATHS_SHOWN} {t.skippedPathsMore}</p>
              )}
            </div>
          )}
          {failed.length > 0 && (
            <div className="flag-box flag-box-conflict" style={{ marginTop: skipped.length || skippedPaths.length ? '0.8rem' : 0 }}>
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.failedTitle}
              </div>
              {failed.slice(0, NOTICE_SHOWN).map((name, i) => (
                <p key={`${name}-${i}`}>{name}</p>
              ))}
              {failed.length > NOTICE_SHOWN && (
                <p>+{failed.length - NOTICE_SHOWN} {t.moreItems}</p>
              )}
            </div>
          )}

          {saveErrors.length > 0 && (
            <div className="flag-box flag-box-conflict" style={{ marginTop: '0.8rem' }} role="alert">
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.saveFailedTitle}
              </div>
              {saveErrors.slice(0, NOTICE_SHOWN).map((failure) => (
                <p key={`${failure.id}-${failure.name}`}>
                  {failure.name ? `${failure.name} — ${failure.message}` : failure.message}
                </p>
              ))}
              {saveErrors.length > NOTICE_SHOWN && (
                <p>+{saveErrors.length - NOTICE_SHOWN} {t.moreItems}</p>
              )}
            </div>
          )}

          <div className="review-list" style={{ marginTop: '1rem' }}>
            {items.slice(0, visibleCount).map(({ file, suggestion }) => {
              const row = rows[file.id] ?? initialRowFor({ file, suggestion });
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
                  initial={{ opacity: 0, y: 8 }}
                  animate={{ opacity: 1, y: 0 }}
                  transition={{ duration: 0.18, ease: 'easeOut' }}
                >
                  <div className="review-row-head">
                    <KindTile kind={file.kind ?? 'سایر'} size={36} />
                    <span className="review-row-name" title={file.originalName}>
                      <bdi>{file.originalName}</bdi>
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
                        aria-pressed={row.kind === k}
                        onClick={() => patchRow(file.id, { kind: k })}
                      >
                        <span className="kind-chip-label">{k}</span>
                      </button>
                    ))}
                  </div>
                </motion.div>
              );
            })}
          </div>
          {items.length > visibleCount && (
            <div className="list-foot">
              <span>
                {t.showing} {formatCount(visibleCount, fa)} {t.of}{' '}
                {formatCount(items.length, fa)}
              </span>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setVisibleCount((c) => c + REVIEW_PAGE_SIZE)}
              >
                {t.showMore}
              </button>
            </div>
          )}
          </fieldset>
        </div>

        <div className="modal-foot">
          {items.length === 0 ? (
            <button type="button" className="btn btn-primary" onClick={requestClose} disabled={saving}>
              {t.close}
            </button>
          ) : (
            <>
              <button type="button" className="btn btn-ghost" onClick={requestClose} disabled={saving}>
                {t.later}
              </button>
              <motion.button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleSaveAll()}
                disabled={saving}
              >
                {saving ? t.saving : t.saveAll}
              </motion.button>
            </>
          )}
        </div>
    </Modal>
  );
}
