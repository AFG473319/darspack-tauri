// Small shared widgets: stat figures, kind tiles/badges, flag pills.
import type { ReactNode } from 'react';
import Icon from './Icon';
import { useTheme } from '../lib/theme-context';
import type { Strings } from '../i18n';
import type { FileKind, LibraryFile } from '../lib/types';

export const KIND_ICONS: Record<FileKind, string> = {
  'جزوه': 'book-open',
  'نمونه‌سوال': 'file-text',
  'کاربرگ': 'grid',
  'تکلیف': 'check',
  'سایر': 'archive',
};

/**
 * One figure in a statistics strip: a value over its label. A card with
 * `onClick` is a real button and carries the `clickable` class plus a
 * forward chevron; a card without one is plain content, not a disabled
 * button.
 */
export function StatCard({
  label,
  onClick,
  children,
}: {
  label: string;
  onClick?: () => void;
  children: ReactNode;
}) {
  const body = (
    <span className="stat-main">
      <span className="stat-value">
        {children}
        {onClick && (
          <span className="stat-go" aria-hidden="true">
            <Icon name="chevron-down" size={14} />
          </span>
        )}
      </span>
      <span className="stat-label" title={label}>
        {label}
      </span>
    </span>
  );
  if (!onClick) return <div className="stat-card">{body}</div>;
  return (
    <button type="button" className="stat-card clickable" onClick={onClick}>
      {body}
    </button>
  );
}

/** Tinted glyph tile with the kind's icon (list rows, dialog headers). */
export function KindTile({ kind, size = 34 }: { kind: FileKind; size?: number }) {
  const { kindColors } = useTheme();
  const color = kindColors[kind] ?? kindColors['سایر'];
  return (
    <span
      className="kind-tile"
      style={{
        width: size,
        height: size,
        color,
        backgroundColor: `color-mix(in srgb, ${color} 14%, transparent)`,
      }}
    >
      <Icon name={KIND_ICONS[kind]} size={size * 0.5} />
    </span>
  );
}

/** Small coloured kind label. */
export function KindBadge({ kind }: { kind: FileKind }) {
  const { kindColors } = useTheme();
  const color = kindColors[kind] ?? kindColors['سایر'];
  return (
    <span
      className="kind-badge"
      style={{ color, backgroundColor: `color-mix(in srgb, ${color} 14%, transparent)` }}
    >
      {kind}
    </span>
  );
}

/**
 * Duplicate/conflict markers for one file. Flags are computed by the
 * core (Rust dedup) or the preview mock — the UI only paints them.
 */
export function FlagBadges({ file, t }: { file: LibraryFile; t: Strings }) {
  const issue = file.issue;
  const hasDuplicate = issue.duplicateIds.length > 0;
  const hasConflict = issue.conflictIds.length > 0;
  if (!hasDuplicate && !hasConflict) return null;
  return (
    <span className="flag-row">
      {hasDuplicate && (
        <span className="flag-pill flag-dup">
          <Icon name="copy" size={12} />
          {t.duplicate}
        </span>
      )}
      {hasConflict && (
        <span className="flag-pill flag-conflict">
          <Icon name="triangle-alert" size={12} />
          {t.conflict}
        </span>
      )}
    </span>
  );
}
