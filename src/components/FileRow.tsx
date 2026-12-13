// One library row: checkbox, kind tile, name + meta line, flag pills.
//
// Rows are motion components with layout enabled, so filtering and
// sorting glide instead of jumping. Entrance is staggered by the parent
// list (variants). The whole row is a button-like surface; the checkbox
// is the only nested interactive element and stops propagation.
import type { MouseEvent as ReactMouseEvent } from 'react';
import { motion, type Variants } from 'motion/react';
import Icon from './Icon';
import { KindTile, FlagBadges } from './ui';
import { persianDigits } from '../lib/normalize';
import { formatSize, formatSchoolYear, formatDateJalali } from '../lib/format';
import type { LibraryFile } from '../lib/types';
import type { Strings } from '../i18n';

const rowVariants: Variants = {
  hidden: { opacity: 0, y: 14 },
  show: (index: number) => ({
    opacity: 1,
    y: 0,
    transition: {
      type: 'spring',
      stiffness: 380,
      damping: 32,
      delay: Math.min(index * 0.035, 0.35),
    },
  }),
};

export default function FileRow({
  file,
  t,
  fa,
  checked,
  active,
  index = 0,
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
  /** Position in the visible list — staggers the entrance. */
  index?: number;
  onToggleCheck: (id: number) => void;
  onOpen: (file: LibraryFile) => void;
  /** Double-click opens the stored file in the OS default viewer. */
  onOpenExternal?: (file: LibraryFile) => void;
  onContextMenu?: (file: LibraryFile, e: ReactMouseEvent) => void;
}) {
  const metaParts: string[] = [];
  metaParts.push(file.subjectName ?? t.noSubject);
  if (file.chapter != null) {
    metaParts.push(`${t.chapter} ${fa ? persianDigits(file.chapter) : file.chapter}`);
  }
  if (file.lesson != null) {
    metaParts.push(`${t.lesson} ${fa ? persianDigits(file.lesson) : file.lesson}`);
  }
  if (file.schoolYear) metaParts.push(formatSchoolYear(file.schoolYear, fa));
  metaParts.push(formatSize(file.sizeBytes, fa));
  metaParts.push(formatDateJalali(file.importedAt, fa));

  return (
    <motion.li
      layout
      custom={index}
      initial="hidden"
      animate="show"
      exit={{ opacity: 0, scale: 0.98, transition: { duration: 0.12 } }}
      variants={rowVariants}
      transition={{ type: 'spring', stiffness: 380, damping: 32 }}
      onContextMenu={(e) => onContextMenu?.(file, e)}
      className={`file-row ${checked ? 'is-checked' : ''} ${active ? 'is-active' : ''} ${file.available ? '' : 'is-missing'}`}
    >
      <button
        type="button"
        className={`row-check ${checked ? 'on' : ''}`}
        aria-label={t.selected}
        onClick={(e) => {
          e.stopPropagation();
          onToggleCheck(file.id);
        }}
      >
        {checked && (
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

      <button
        type="button"
        className="row-main"
        onClick={() => onOpen(file)}
        onDoubleClick={() => onOpenExternal?.(file)}
      >
        <KindTile kind={file.kind ?? 'سایر'} />
        <span className="row-text">
          <span className="row-name" title={file.originalName}>
            {file.originalName}
          </span>
          <span className="row-meta">
            {file.kind} {fa ? '، ' : ', '}
            {metaParts.join(fa ? '، ' : ', ')}
          </span>
        </span>
        <span className="row-side">
          <FlagBadges file={file} t={t} />
        </span>
      </button>
    </motion.li>
  );
}
