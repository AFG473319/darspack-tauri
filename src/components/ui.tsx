// Small shared widgets: animated counters, stat cards, kind tiles/badges, flag pills.
import { useEffect, useRef, type ReactNode } from 'react';
import { motion, useMotionValue, useSpring, useTransform } from 'motion/react';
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

/** Number that springs to its value whenever it changes (stat cards). */
export function AnimatedNumber({
  value,
  format,
}: {
  value: number;
  format: (n: number) => string;
}) {
  const mv = useMotionValue(0);
  const spring = useSpring(mv, { stiffness: 90, damping: 20, mass: 0.6 });
  const text = useTransform(spring, (v: number) => format(Math.max(0, Math.round(v))));
  const ref = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    const unsub = text.on('change', (latest: string) => {
      if (ref.current) ref.current.textContent = latest;
    });
    mv.set(value);
    return unsub;
  }, [mv, text, value]);

  return <span ref={ref}>{format(0)}</span>;
}

/**
 * One figure in a statistics strip: an icon tile beside a stacked
 * value over its label. A card with `onClick` is a real button and
 * carries the `clickable` class plus a forward chevron; a card
 * without one is plain content, not a disabled button.
 */
export function StatCard({
  icon,
  label,
  delay = 0,
  onClick,
  children,
}: {
  icon: string;
  label: string;
  delay?: number;
  onClick?: () => void;
  children: ReactNode;
}) {
  const className = `stat-card${onClick ? ' clickable' : ''}`;
  const entrance = {
    className,
    initial: { opacity: 0, y: 16 },
    animate: { opacity: 1, y: 0 },
    transition: { delay, type: 'spring' as const, stiffness: 300, damping: 28 },
  };
  const body = (
    <>
      <span className="stat-icon">
        <Icon name={icon} size={20} />
      </span>
      <span className="stat-main">
        <span className="stat-value">{children}</span>
        <span className="stat-label" title={label}>
          {label}
        </span>
      </span>
      {onClick && (
        <span className="stat-go" aria-hidden="true">
          <Icon name="chevron-down" size={16} />
        </span>
      )}
    </>
  );
  if (!onClick) return <motion.div {...entrance}>{body}</motion.div>;
  return (
    <motion.button type="button" {...entrance} onClick={onClick}>
      {body}
    </motion.button>
  );
}

/** Coloured tile with the kind's icon (list rows, detail header). */
export function KindTile({ kind, size = 42 }: { kind: FileKind; size?: number }) {
  const { kindColors } = useTheme();
  const color = kindColors[kind] ?? kindColors['سایر'];
  return (
    <span
      className="kind-tile"
      style={{
        width: size,
        height: size,
        color,
        backgroundColor: `${color}1f`,
        borderColor: `${color}33`,
      }}
    >
      <Icon name={KIND_ICONS[kind]} size={size * 0.46} />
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
      style={{ color, backgroundColor: `${color}1c`, borderColor: `${color}30` }}
    >
      {kind}
    </span>
  );
}

/**
 * Duplicate/conflict pills for one file. Flags are computed by the core
 * (Rust dedup) or the preview mock — the UI only paints them. New flags
 * pop in with a spring; this is the «alive» detail users notice first.
 */
export function FlagBadges({ file, t }: { file: LibraryFile; t: Strings }) {
  const issue = file.issue;
  const pills = [];
  if (issue.duplicateIds.length > 0) {
    pills.push(
      <motion.span
        key="dup"
        className="flag-pill flag-dup"
        initial={{ scale: 0.6, opacity: 0 }}
        animate={{ scale: 1, opacity: 1 }}
        transition={{ type: 'spring', stiffness: 500, damping: 22 }}
      >
        <Icon name="copy" size={12} />
        {t.duplicate}
      </motion.span>,
    );
  }
  if (issue.conflictIds.length > 0) {
    pills.push(
      <motion.span
        key="conf"
        className="flag-pill flag-conflict"
        initial={{ scale: 0.6, opacity: 0 }}
        animate={{ scale: 1, opacity: 1 }}
        transition={{ type: 'spring', stiffness: 500, damping: 22, delay: 0.05 }}
      >
        <Icon name="triangle-alert" size={12} />
        {t.conflict}
      </motion.span>,
    );
  }
  if (!pills.length) return null;
  return <span className="flag-row">{pills}</span>;
}
