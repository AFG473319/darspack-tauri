// Library statistics (آمار): the same numbers the MCP tool reports.
import { motion } from 'motion/react';
import Icon from './Icon';
import { StatCard } from './ui';
import { useTheme } from '../lib/theme-context';
import { formatCount, formatSize } from '../lib/format';
import type { Strings } from '../i18n';
import type { FileKind, LibraryStats } from '../lib/types';

function Bar({ value, max, color }: { value: number; max: number; color: string }) {
  return (
    <span className="stat-bar">
      <motion.span
        className="stat-bar-fill"
        style={{ backgroundColor: color }}
        initial={{ width: 0 }}
        animate={{ width: `${max ? (value / max) * 100 : 0}%` }}
        transition={{ duration: 0.35, ease: 'easeOut' }}
      />
    </span>
  );
}

export default function StatsScreen({
  t,
  fa,
  stats,
}: {
  t: Strings;
  fa: boolean;
  stats: LibraryStats | null;
}) {
  const { kindColors } = useTheme();

  if (!stats) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.statsTitle}</h1>
        <div className="skeleton-list" aria-hidden="true">
          {[0, 1, 2].map((i) => <div key={i} className="skeleton-row" />)}
        </div>
      </div>
    );
  }

  const maxSubject = Math.max(1, ...stats.perSubject.map(([, c]) => c));
  const maxKind = Math.max(1, ...stats.perKind.map(([, c]) => c));

  return (
    <div className="screen-pad">
      <h1 className="screen-title">{t.statsTitle}</h1>

      <div className="stat-row">
        <StatCard label={t.filesCount}>{formatCount(stats.fileCount, fa)}</StatCard>
        <StatCard label={t.totalSize}>
          <span dir="ltr">{formatSize(stats.totalBytes, fa)}</span>
        </StatCard>
        <StatCard label={t.savedBytes}>
          <span dir="ltr">{formatSize(stats.dedupBytesSaved, fa)}</span>
        </StatCard>
        <StatCard label={t.navUnclassified}>{formatCount(stats.unclassifiedCount, fa)}</StatCard>
      </div>

      <div className="stats-grid">
        <section className="settings-card">
          <h2 className="settings-heading"><Icon name="book-open" size={17} />{t.perSubject}</h2>
          {stats.perSubject.length === 0 ? <p className="modal-sub">{t.historyEmpty}</p> : (
            <div className="stat-list">
              {stats.perSubject.map(([name, count]) => (
                <div key={name} className="stat-list-row">
                  <span className="stat-list-name">{name}</span>
                  <Bar value={count} max={maxSubject} color="var(--accent)" />
                  <span className="stat-list-count">{fa ? formatCount(count, fa) : count}</span>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="settings-card">
          <h2 className="settings-heading"><Icon name="grid" size={17} />{t.perKind}</h2>
          {stats.perKind.length === 0 ? <p className="modal-sub">{t.historyEmpty}</p> : (
            <div className="stat-list">
              {stats.perKind.map(([kind, count]) => (
                <div key={kind} className="stat-list-row">
                  <span className="stat-list-name">{kind}</span>
                  <Bar
                    value={count}
                    max={maxKind}
                    color={kindColors[kind as FileKind] ?? 'var(--faint)'}
                  />
                  <span className="stat-list-count">{fa ? formatCount(count, fa) : count}</span>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
