// Small shared widgets: stat figures, kind tiles/badges, flag pills, dialogs.
import { useEffect, useRef, type CSSProperties, type ReactNode } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { useTheme } from '../lib/theme-context';
import { useKeyLayer } from '../lib/key-layers';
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

/** Missing-content marker for files whose stored bytes are gone. */
export function MissingBadge({ t }: { t: Strings }) {
  return (
    <span className="flag-pill flag-conflict">
      <Icon name="triangle-alert" size={12} />
      {t.fileMissing}
    </span>
  );
}

/**
 * Shared dialog shell: backdrop, panel, focus handling, and a guarded
 * close. While `saving` is set, backdrop clicks, Escape and the close
 * affordances built on `attemptClose` are refused. While `dirty` is
 * set, closing first asks with `discardConfirm` when one is given.
 * Focus moves to the panel on open, Tab stays inside the panel, and
 * focus returns to the previously focused element on close.
 */
export function Modal({
  label,
  closeLabel,
  onClose,
  saving = false,
  dirty = false,
  discardConfirm,
  style,
  children,
}: {
  label: string;
  closeLabel: string;
  onClose: () => void;
  saving?: boolean;
  dirty?: boolean;
  /** Localized confirmation text shown before a dirty close. */
  discardConfirm?: string;
  style?: CSSProperties;
  children: ReactNode;
}) {
  const panelRef = useRef<HTMLDivElement | null>(null);
  const stateRef = useRef({ saving, dirty, discardConfirm });
  const onCloseRef = useRef(onClose);
  useEffect(() => {
    stateRef.current = { saving, dirty, discardConfirm };
    onCloseRef.current = onClose;
  });

  const attemptClose = (): void => {
    const { saving: busyNow, dirty: dirtyNow, discardConfirm: confirmText } = stateRef.current;
    if (busyNow) return;
    if (dirtyNow && confirmText && !window.confirm(confirmText)) return;
    onCloseRef.current();
  };
  const attemptCloseRef = useRef(attemptClose);
  useEffect(() => {
    attemptCloseRef.current = attemptClose;
  });
  const layerRef = useKeyLayer('modal', () => attemptCloseRef.current());

  useEffect(() => {
    const panel = panelRef.current;
    const previousFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    panel?.focus({ preventScroll: true });

    const focusableItems = (): HTMLElement[] => {
      if (!panel) return [];
      return Array.from(
        panel.querySelectorAll<HTMLElement>(
          'a[href]:not([disabled]), button:not([disabled]), input:not([disabled]), ' +
            'select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
        ),
      ).filter((el) => el.getClientRects().length > 0);
    };

    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== 'Tab') return;
      if (!layerRef.current?.isTop()) return;
      const items = focusableItems();
      if (items.length === 0) {
        e.preventDefault();
        panel?.focus({ preventScroll: true });
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (e.shiftKey) {
        if (active === first || active === panel || !panel?.contains(active)) {
          e.preventDefault();
          last.focus();
        }
      } else if (active === last || !panel?.contains(active)) {
        e.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
    };
  }, [layerRef]);

  return (
    <motion.div
      className="modal-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      onClick={attemptClose}
      role="dialog"
      aria-modal="true"
      aria-label={label}
      aria-busy={saving || undefined}
    >
      <motion.div
        ref={panelRef}
        tabIndex={-1}
        className="modal-panel"
        style={style}
        initial={{ opacity: 0, y: 8 }}
        animate={{ opacity: 1, y: 0 }}
        exit={{ opacity: 0, y: 4 }}
        transition={{ duration: 0.16, ease: [0.2, 0, 0, 1] }}
        onClick={(e) => e.stopPropagation()}
      >
        {children}
        <button
          type="button"
          className="icon-btn modal-close"
          onClick={attemptClose}
          aria-label={closeLabel}
          title={closeLabel}
          disabled={saving}
        >
          <Icon name="x" size={17} />
        </button>
      </motion.div>
    </motion.div>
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
