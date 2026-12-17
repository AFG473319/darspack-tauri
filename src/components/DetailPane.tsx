// File detail inspector: editable metadata + flag explanations.
//
// A fixed panel with its own scroll area (the page never scrolls it
// away) and a short slide-in from the end edge.
// The form is a full-replace edit (same contract as the Python app's
// metadata dialog): subject text (empty clears it — unclassified is a
// first-class state, never silently invented), فصل/درس numbers, kind
// chips, school year, tags, note. Duplicate/conflict groups link to
// their other files so the user — never the app — decides what to do
// about them. Deleting here moves the file to the trash (recoverable).
import { useEffect, useRef, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindTile, KindBadge, MissingBadge } from './ui';
import SubjectField from './SubjectField';
import { KINDS } from '../theme';
import { latinDigits } from '../lib/normalize';
import { parsePositiveIntField } from '../lib/metadata';
import { registerDetailGuard } from '../lib/detail-guard';
import { formatSize, formatSchoolYear, formatDateJalali } from '../lib/format';
import type { Strings } from '../i18n';
import type {
  FileKind,
  LibraryFile,
  SubjectCount,
  UpdateFileMetaPayload,
} from '../lib/types';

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
  const savedTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    return () => {
      if (confirmTimer.current) window.clearTimeout(confirmTimer.current);
      if (savedTimer.current) window.clearTimeout(savedTimer.current);
    };
  }, []);

  const savingNow = saveState === 'saving';
  const parsedChapterNow = parsePositiveIntField(chapter);
  const parsedLessonNow = parsePositiveIntField(lesson);
  const chapterValue = parsedChapterNow.ok ? parsedChapterNow.value : undefined;
  const lessonValue = parsedLessonNow.ok ? parsedLessonNow.value : undefined;
  const dirty =
    subjectName.trim() !== (file.subjectName ?? '') ||
    !parsedChapterNow.ok ||
    chapterValue !== file.chapter ||
    !parsedLessonNow.ok ||
    lessonValue !== file.lesson ||
    kind !== (file.kind ?? 'سایر') ||
    (schoolYear.trim() || null) !== file.schoolYear ||
    note !== file.note ||
    JSON.stringify(parseTags(tagsText)) !== JSON.stringify(file.tags ?? []);

  const confirmNavigation = (): boolean => {
    if (savingNow) return false;
    if (dirty && !window.confirm(t.discardChanges)) return false;
    return true;
  };

  const attemptClose = (): void => {
    if (!confirmNavigation()) return;
    onClose();
  };
  const attemptCloseRef = useRef(attemptClose);
  const confirmNavigationRef = useRef(confirmNavigation);
  useEffect(() => {
    attemptCloseRef.current = attemptClose;
    confirmNavigationRef.current = confirmNavigation;
  });

  // Navigation requested outside this pane (a row click, a sidebar
  // stop) passes through the same discard question as its own
  // close button.
  useEffect(() => {
    registerDetailGuard(() => confirmNavigationRef.current());
    return () => registerDetailGuard(null);
  }, []);

  const attemptJump = (id: number): void => {
    if (!confirmNavigation()) return;
    onJump(id);
  };

  // When the record changes under this pane (another edit applied
  // elsewhere), a form holding no edits of its own takes the new
  // values as its baseline instead of overwriting them on save.
  const baselineRef = useRef(file);
  useEffect(() => {
    const prev = baselineRef.current;
    if (prev === file) return;
    baselineRef.current = file;
    const prevChapter = parsePositiveIntField(chapter);
    const prevLesson = parsePositiveIntField(lesson);
    const dirtyAgainstPrev =
      subjectName.trim() !== (prev.subjectName ?? '') ||
      !prevChapter.ok ||
      (prevChapter.ok ? prevChapter.value : undefined) !== prev.chapter ||
      !prevLesson.ok ||
      (prevLesson.ok ? prevLesson.value : undefined) !== prev.lesson ||
      kind !== (prev.kind ?? 'سایر') ||
      (schoolYear.trim() || null) !== prev.schoolYear ||
      note !== prev.note ||
      JSON.stringify(parseTags(tagsText)) !== JSON.stringify(prev.tags ?? []);
    if (dirtyAgainstPrev) return;
    setSubjectName(file.subjectName ?? '');
    setChapter(file.chapter != null ? String(file.chapter) : '');
    setLesson(file.lesson != null ? String(file.lesson) : '');
    setKind(file.kind ?? 'سایر');
    setSchoolYear(file.schoolYear ?? '');
    setNote(file.note ?? '');
    setTagsText((file.tags ?? []).join(fa ? '، ' : ', '));
    setSaveError('');
  }, [file, subjectName, chapter, lesson, kind, schoolYear, note, tagsText, fa]);

  // Escape closes this pane only when no dialog is open above it;
  // dialogs answer Escape themselves.
  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== 'Escape' && e.code !== 'Escape') return;
      if (document.querySelector('.modal-backdrop')) return;
      e.preventDefault();
      e.stopPropagation();
      attemptCloseRef.current();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, []);

  const issue = file.issue;
  const nameOf = (id: number): string =>
    allFiles.find((f) => f.id === id)?.originalName ?? `#${id}`;

  const handleSave = async (): Promise<void> => {
    const parsedChapter = parsePositiveIntField(chapter);
    const parsedLesson = parsePositiveIntField(lesson);
    if (!parsedChapter.ok || !parsedLesson.ok) {
      if (savedTimer.current) window.clearTimeout(savedTimer.current);
      const labels: string[] = [];
      if (!parsedChapter.ok) labels.push(`${t.chapter} ${t.invalidPositiveInt}`);
      if (!parsedLesson.ok) labels.push(`${t.lesson} ${t.invalidPositiveInt}`);
      setSaveState('idle');
      setSaveError(labels.join(fa ? '؛ ' : '; '));
      return;
    }
    setSaveState('saving');
    setSaveError('');
    try {
      await onSave({
        fileId: file.id,
        subjectName: subjectName.trim(),
        chapter: parsedChapter.value,
        lesson: parsedLesson.value,
        kind,
        schoolYear: schoolYear.trim() || null,
        note,
        tags: parseTags(tagsText),
      });
      setSaveState('saved');
      if (savedTimer.current) window.clearTimeout(savedTimer.current);
      savedTimer.current = window.setTimeout(() => setSaveState('idle'), 1600);
    } catch (e) {
      if (savedTimer.current) window.clearTimeout(savedTimer.current);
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
      initial={{ x: fa ? -24 : 24, opacity: 0 }}
      animate={{ x: 0, opacity: 1 }}
      exit={{ x: fa ? -24 : 24, opacity: 0 }}
      transition={{ duration: 0.2, ease: [0.2, 0, 0, 1] }}
      aria-label={file.originalName}
    >
      <div className="detail-head">
        <KindTile kind={file.kind ?? 'سایر'} size={44} />
        <div className="detail-title-wrap">
          <div className="detail-name" title={file.originalName}>
            <bdi>{file.originalName}</bdi>
          </div>
          <div className="detail-sub">
            <KindBadge kind={file.kind ?? 'سایر'} />
            <span dir="ltr">{formatSize(file.sizeBytes, fa)}</span>
            <span>{formatDateJalali(file.importedAt, fa)}</span>
          </div>
        </div>
        <button type="button" className="icon-btn" onClick={attemptClose} aria-label={t.close} disabled={savingNow}>
          <Icon name="x" size={18} />
        </button>
      </div>

      <div className="detail-scroll">
        {onOpenExternal && (
          <button
            type="button"
            className="btn btn-ghost detail-open"
            onClick={() => onOpenExternal(file)}
            disabled={!file.available}
          >
            <Icon name="external-link" size={16} />
            {t.openFile}
          </button>
        )}

        {!file.available && (
          <div className="flag-box flag-box-warn" role="alert">
            <div className="flag-box-title">
              <MissingBadge t={t} />
            </div>
            <p>{t.fileMissingHint}</p>
          </div>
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
                <button key={id} type="button" className="flag-link" onClick={() => attemptJump(id)}>
                  <Icon name="external-link" size={13} />
                  <span>
                    <bdi>{nameOf(id)}</bdi>
                  </span>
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
                <button key={id} type="button" className="flag-link" onClick={() => attemptJump(id)}>
                  <Icon name="external-link" size={13} />
                  <span>
                    <bdi>{nameOf(id)}</bdi>
                  </span>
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
          <fieldset disabled={savingNow}>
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
                  aria-pressed={kind === k}
                  onClick={() => setKind(k)}
                >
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

          <button
            type="submit"
            className={`btn btn-primary detail-save ${saveState === 'saved' ? 'saved' : ''}`}
            disabled={saveState === 'saving'}
          >
            {saveState === 'saved' ? (
              <>
                <span className="saved-check">
                  <Icon name="check" size={17} />
                </span>
                {t.saved}
              </>
            ) : saveState === 'saving' ? (
              t.saving
            ) : (
              t.save
            )}
          </button>
          </fieldset>
        </form>

        <div className="detail-delete">
          <button
            type="button"
            className={`btn btn-danger ${confirmDelete ? 'armed' : ''}`}
            disabled={savingNow}
            onClick={handleDeleteClick}
          >
            <Icon name="trash-2" size={16} />
            {confirmDelete ? `${t.confirmAction} ${t.deleteToTrash}` : t.deleteToTrash}
          </button>
        </div>

        <dl className="detail-facts">
          <div>
            <dt>{t.storedPath}</dt>
            <dd className="mono" title={storedPath}>
              <bdi>{storedPath}</bdi>
            </dd>
          </div>
          <div>
            <dt>{t.sha256}</dt>
            <dd className="mono" title={file.sha256}>
              <bdi>{String(file.sha256).slice(0, 16)}…</bdi>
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
            <dd>
              <span dir="ltr">{formatSize(file.sizeBytes, fa)}</span>
            </dd>
          </div>
        </dl>
      </div>
    </motion.aside>
  );
}
