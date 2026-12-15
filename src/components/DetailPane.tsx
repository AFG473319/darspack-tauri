// File detail inspector: editable metadata + flag explanations.
//
// A fixed panel with its own scroll area (the page never scrolls it
// away), a themed header band, and a spring entrance from the end edge.
// The form is a full-replace edit (same contract as the Python app's
// metadata dialog): subject text (empty clears it — unclassified is a
// first-class state, never silently invented), فصل/درس numbers, kind
// chips, school year, tags, note. Duplicate/conflict groups link to
// their other files so the user — never the app — decides what to do
// about them. Deleting here moves the file to the trash (recoverable).
import { useEffect, useRef, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindTile, KindBadge } from './ui';
import SubjectField from './SubjectField';
import { KINDS } from '../theme';
import { latinDigits } from '../lib/normalize';
import { formatSize, formatSchoolYear, formatDateJalali } from '../lib/format';
import type { Strings } from '../i18n';
import type {
  FileKind,
  LibraryFile,
  SubjectCount,
  UpdateFileMetaPayload,
} from '../lib/types';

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

function errMsg(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export default function DetailPane({
  file,
  t,
  fa,
  subjects,
  libraryPath,
  onClose,
  onOpenExternal,
  onSave,
  onJump,
  onDelete,
  allFiles,
}: {
  file: LibraryFile;
  t: Strings;
  fa: boolean;
  subjects: SubjectCount[];
  libraryPath: string;
  onClose: () => void;
  /** Open the stored file in the OS default viewer. */
  onOpenExternal?: (file: LibraryFile) => void;
  onSave: (payload: UpdateFileMetaPayload) => Promise<LibraryFile>;
  onJump: (id: number) => void;
  onDelete: (file: LibraryFile) => void | Promise<void>;
  allFiles: LibraryFile[];
}) {
  const [subjectName, setSubjectName] = useState(file.subjectName ?? '');
  const [chapter, setChapter] = useState(file.chapter != null ? String(file.chapter) : '');
  const [lesson, setLesson] = useState(file.lesson != null ? String(file.lesson) : '');
  const [kind, setKind] = useState<FileKind>(file.kind ?? 'سایر');
  const [schoolYear, setSchoolYear] = useState(file.schoolYear ?? '');
  const [note, setNote] = useState(file.note ?? '');
  const [tagsText, setTagsText] = useState((file.tags ?? []).join(fa ? '، ' : ', '));
  const [saveState, setSaveState] = useState<'idle' | 'saving' | 'saved'>('idle');
  const [saveError, setSaveError] = useState('');
  const [confirmDelete, setConfirmDelete] = useState(false);
  const confirmTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    return () => {
      if (confirmTimer.current) window.clearTimeout(confirmTimer.current);
    };
  }, []);

  const issue = file.issue;
  const nameOf = (id: number): string =>
    allFiles.find((f) => f.id === id)?.originalName ?? `#${id}`;

  const handleSave = async (): Promise<void> => {
    setSaveState('saving');
    setSaveError('');
    try {
      await onSave({
        fileId: file.id,
        subjectName: subjectName.trim(),
        chapter: parsePositiveInt(chapter),
        lesson: parsePositiveInt(lesson),
        kind,
        schoolYear: schoolYear.trim() || null,
        note,
        tags: parseTags(tagsText),
      });
      setSaveState('saved');
      setTimeout(() => setSaveState('idle'), 1600);
    } catch (e) {
      setSaveState('idle');
      setSaveError(errMsg(e));
    }
  };

  const handleDeleteClick = (): void => {
    if (!confirmDelete) {
      setConfirmDelete(true);
      confirmTimer.current = window.setTimeout(() => setConfirmDelete(false), 3000);
      return;
    }
    if (confirmTimer.current) window.clearTimeout(confirmTimer.current);
    void onDelete(file);
  };

  const storedPath = libraryPath
    ? `${libraryPath.replace(/[/\\]+$/, '')}/files/${file.storedName}`
    : `files/${file.storedName}`;

  return (
    <motion.aside
      className="detail-pane"
      initial={{ x: fa ? -48 : 48, opacity: 0 }}
      animate={{ x: 0, opacity: 1 }}
      exit={{ x: fa ? -48 : 48, opacity: 0 }}
      transition={{ type: 'spring', stiffness: 320, damping: 32 }}
      aria-label={file.originalName}
    >
      <div className="detail-head">
        <KindTile kind={file.kind ?? 'سایر'} size={48} />
        <div className="detail-title-wrap">
          <div className="detail-name" title={file.originalName}>
            {file.originalName}
          </div>
          <div className="detail-sub">
            <KindBadge kind={file.kind ?? 'سایر'} />
            <span>{formatSize(file.sizeBytes, fa)}</span>
            <span>{formatDateJalali(file.importedAt, fa)}</span>
          </div>
        </div>
        <button type="button" className="icon-btn" onClick={onClose} aria-label={t.close}>
          <Icon name="x" size={18} />
        </button>
      </div>

      <div className="detail-scroll">
        {onOpenExternal && (
          <button
            type="button"
            className="btn btn-ghost detail-open"
            onClick={() => onOpenExternal(file)}
          >
            <Icon name="external-link" size={16} />
            {t.openFile}
          </button>
        )}

        {issue.duplicateIds.length > 0 && (
          <div className="flag-box flag-box-dup">
            <div className="flag-box-title">
              <Icon name="copy" size={15} />
              {t.duplicate} — {t.sameContentDiffName}
            </div>
            <p>{t.duplicateHelp}</p>
            <div className="flag-links">
              {issue.duplicateIds.map((id) => (
                <button key={id} type="button" className="flag-link" onClick={() => onJump(id)}>
                  <Icon name="external-link" size={13} />
                  <span>{nameOf(id)}</span>
                </button>
              ))}
            </div>
          </div>
        )}

        {issue.conflictIds.length > 0 && (
          <div className="flag-box flag-box-conflict">
            <div className="flag-box-title">
              <Icon name="triangle-alert" size={15} />
              {t.conflict}
            </div>
            <p>{t.conflictHelp}</p>
            <div className="flag-links">
              {issue.conflictIds.map((id) => (
                <button key={id} type="button" className="flag-link" onClick={() => onJump(id)}>
                  <Icon name="external-link" size={13} />
                  <span>{nameOf(id)}</span>
                </button>
              ))}
            </div>
          </div>
        )}

        {!file.subjectName && (
          <div className="flag-box flag-box-warn">
            <div className="flag-box-title">
              <Icon name="circle-help" size={15} />
              {t.navUnclassified}
            </div>
            <p>{t.setSubjectHint}</p>
          </div>
        )}

        <form
          className="detail-form"
          onSubmit={(e) => {
            e.preventDefault();
            void handleSave();
          }}
        >
          <SubjectField
            label={t.subject}
            value={subjectName}
            onChange={setSubjectName}
            subjects={subjects.map((s) => s.name)}
            placeholder={t.subjectPlaceholder}
          />

          <div className="field-row">
            <label className="field">
              <span className="field-label">{t.chapter}</span>
              <input
                value={chapter}
                onChange={(e) => setChapter(e.target.value)}
                inputMode="numeric"
                placeholder="—"
              />
            </label>
            <label className="field">
              <span className="field-label">{t.lesson}</span>
              <input
                value={lesson}
                onChange={(e) => setLesson(e.target.value)}
                inputMode="numeric"
                placeholder="—"
              />
            </label>
          </div>

          <div className="field">
            <span className="field-label">{t.kind}</span>
            <div className="kind-chips">
              {KINDS.map((k) => (
                <button
                  key={k}
                  type="button"
                  className={`kind-chip ${kind === k ? 'on' : ''}`}
                  onClick={() => setKind(k)}
                >
                  {kind === k && (
                    <motion.span
                      layoutId="kind-chip-pill"
                      className="kind-chip-pill"
                      transition={{ type: 'spring', stiffness: 500, damping: 38 }}
                    />
                  )}
                  <span className="kind-chip-label">{k}</span>
                </button>
              ))}
            </div>
          </div>

          <div className="field-row">
            <label className="field">
              <span className="field-label">{t.schoolYear}</span>
              <input
                value={schoolYear}
                onChange={(e) => setSchoolYear(latinDigits(e.target.value))}
                placeholder="1405-1406"
                dir="ltr"
                style={{ textAlign: 'left' }}
              />
            </label>

            <label className="field">
              <span className="field-label">{t.tags}</span>
              <input
                value={tagsText}
                onChange={(e) => setTagsText(e.target.value)}
                placeholder={t.tagPlaceholder}
              />
            </label>
          </div>

          <label className="field">
            <span className="field-label">{t.note}</span>
            <textarea
              value={note}
              onChange={(e) => setNote(e.target.value)}
              placeholder={t.notePlaceholder}
              rows={2}
            />
          </label>

          {saveError && (
            <div className="flag-box flag-box-conflict" role="alert">
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.saveFailedTitle}
              </div>
              <p>{saveError}</p>
            </div>
          )}

          <motion.button
            type="submit"
            className={`btn btn-primary detail-save ${saveState === 'saved' ? 'saved' : ''}`}
            whileTap={{ scale: 0.97 }}
            disabled={saveState === 'saving'}
          >
            {saveState === 'saved' ? (
              <>
                <motion.span
                  initial={{ scale: 0.4, rotate: -30 }}
                  animate={{ scale: 1, rotate: 0 }}
                  transition={{ type: 'spring', stiffness: 500, damping: 20 }}
                  className="saved-check"
                >
                  <Icon name="check" size={17} />
                </motion.span>
                {t.saved}
              </>
            ) : saveState === 'saving' ? (
              t.saving
            ) : (
              t.save
            )}
          </motion.button>
        </form>

        <div className="detail-delete">
          <button
            type="button"
            className={`btn btn-danger ${confirmDelete ? 'armed' : ''}`}
            onClick={handleDeleteClick}
          >
            <Icon name="trash-2" size={16} />
            {confirmDelete ? `${t.confirmAction} ${t.deleteToTrash}` : t.deleteToTrash}
          </button>
        </div>

        <dl className="detail-facts">
          <div>
            <dt>{t.storedPath}</dt>
            <dd className="mono" dir="ltr" title={storedPath}>
              {storedPath}
            </dd>
          </div>
          <div>
            <dt>{t.sha256}</dt>
            <dd className="mono" dir="ltr" title={file.sha256}>
              {String(file.sha256).slice(0, 16)}…
            </dd>
          </div>
          <div>
            <dt>{t.importedAt}</dt>
            <dd>
              {formatDateJalali(file.importedAt, fa)}
              {file.schoolYear ? ` · ${formatSchoolYear(file.schoolYear, fa)}` : ''}
            </dd>
          </div>
          <div>
            <dt>{t.size}</dt>
            <dd>{formatSize(file.sizeBytes, fa)}</dd>
          </div>
        </dl>
      </div>
    </motion.aside>
  );
}
