// One library row: checkbox, kind glyph, name + meta line, flags.
//
// The whole row is a button-like surface; the checkbox is the only
// nested interactive element and stops propagation. The kind travels
// as the glyph and a screen-reader label, so the meta line stays short
// enough to scan. Names and sizes are wrapped in <bdi> / dir="ltr" so
// mixed Persian–Latin text keeps the row's alignment and reads in the
// right order.
import { Fragment, memo, useEffect, useRef, type MouseEvent as ReactMouseEvent, type ReactNode } from 'react';
import Icon from './Icon';
import { KindTile, FlagBadges, MissingBadge } from './ui';
import { persianDigits } from '../lib/normalize';
import { formatSize, formatDateJalali } from '../lib/format';
import type { LibraryFile } from '../lib/types';
import type { Strings } from '../i18n';

function FileRow({
  file,
  t,
  fa,
  checked,
  active,
  onToggleCheck,
  onOpen,
  onOpenExternal,
  onContextMenu,
}: {
  file: LibraryFile;
  t: Strings;
  fa: boolean;
  checked: boolean;
  active: boolean;
  onToggleCheck: (id: number) => void;
  onOpen: (file: LibraryFile) => void;
  /** Double-click opens the stored file in the OS default viewer. */
  onOpenExternal?: (file: LibraryFile) => void;
  onContextMenu?: (file: LibraryFile, e: ReactMouseEvent) => void;
}) {
  const clickTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    return () => {
      if (clickTimer.current) window.clearTimeout(clickTimer.current);
    };
  }, []);

  const meta: ReactNode[] = [file.subjectName ?? t.noSubject];
  if (file.chapter != null) {
    meta.push(`${t.chapter} ${fa ? persianDigits(file.chapter) : file.chapter}`);
  }
  if (file.lesson != null) {
    meta.push(`${t.lesson} ${fa ? persianDigits(file.lesson) : file.lesson}`);
  }
  meta.push(
    <span dir="ltr" key="size">
      {formatSize(file.sizeBytes, fa)}
    </span>,
  );
  meta.push(formatDateJalali(file.importedAt, fa));

  // A mouse click opens the detail pane after a short delay, so a
  // double-click can cancel it and open the stored file instead.
  // Keyboard activation reports detail 0 and opens at once.
  const handleClick = (e: ReactMouseEvent<HTMLButtonElement>): void => {
    if (clickTimer.current) window.clearTimeout(clickTimer.current);
    if (e.detail === 0) {
      clickTimer.current = undefined;
      onOpen(file);
      return;
    }
    clickTimer.current = window.setTimeout(() => {
      clickTimer.current = undefined;
      onOpen(file);
    }, 220);
  };

  const handleDoubleClick = (): void => {
    if (!onOpenExternal) return;
    if (clickTimer.current) window.clearTimeout(clickTimer.current);
    clickTimer.current = undefined;
    onOpenExternal(file);
  };

  return (
    <li
      onContextMenu={(e) => onContextMenu?.(file, e)}
      className={`file-row ${checked ? 'is-checked' : ''} ${active ? 'is-active' : ''} ${file.available ? '' : 'is-missing'}`}
    >
      <button
        type="button"
        className={`row-check ${checked ? 'on' : ''}`}
        aria-label={`${t.selected}: ${file.originalName}`}
        aria-pressed={checked}
        onClick={(e) => {
          e.stopPropagation();
          onToggleCheck(file.id);
        }}
      >
        {checked && (
          <span className="row-check-box">
            <Icon name="check" size={13} />
          </span>
        )}
      </button>

      <button
        type="button"
        className="row-main"
        onClick={handleClick}
        onDoubleClick={handleDoubleClick}
      >
        <KindTile kind={file.kind ?? 'سایر'} />
        <span className="row-text">
          <span className="row-name" title={file.originalName}>
            <bdi>{file.originalName}</bdi>
          </span>
          <span className="row-meta">
            <span className="sr-only">{file.kind}</span>
            {meta.map((part, i) => (
              <Fragment key={i}>
                {i > 0 ? ' · ' : ''}
                {part}
              </Fragment>
            ))}
          </span>
        </span>
        <span className="row-side">
          <FlagBadges file={file} t={t} />
          {!file.available && <MissingBadge t={t} />}
        </span>
      </button>
    </li>
  );
}

export default memo(FileRow);
