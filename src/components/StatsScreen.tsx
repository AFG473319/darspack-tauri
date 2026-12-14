// Library statistics (آمار): the same numbers the MCP tool reports.
import { motion } from 'motion/react';
import Icon from './Icon';
import { AnimatedNumber, StatCard } from './ui';
import { formatCount, formatSize } from '../lib/format';
import type { Strings } from '../i18n';
import type { LibraryStats } from '../lib/types';

function Bar({ value, max, color }: { value: number; max: number; color: string }) {
  return (
    <span className="stat-bar">
      <motion.span
        className="stat-bar-fill"
        style={{ backgroundColor: color }}
        initial={{ width: 0 }}
        animate={{ width: `${max ? (value / max) * 100 : 0}%` }}
        transition={{ type: 'spring', stiffness: 120, damping: 22 }}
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

      <div className="stat-row" style={{ marginTop: '1.1rem' }}>
        <StatCard icon="file-text" label={t.filesCount} delay={0}>
          <AnimatedNumber value={stats.fileCount} format={(n) => formatCount(n, fa)} />
        </StatCard>
        <StatCard icon="archive" label={t.totalSize} delay={0.06}>
          {formatSize(stats.totalBytes, fa)}
        </StatCard>
        <StatCard icon="sparkles" label={t.savedBytes} delay={0.12}>
          {formatSize(stats.dedupBytesSaved, fa)}
        </StatCard>
        <StatCard icon="circle-help" label={t.navUnclassified} delay={0.18}>
          <AnimatedNumber value={stats.unclassifiedCount} format={(n) => formatCount(n, fa)} />
        </StatCard>
      </div>

      <div className="stats-grid">
        <section className="settings-card">
          <h2 className="settings-heading"><Icon name="book-open" size={17} />{t.perSubject}</h2>
          {stats.perSubject.length === 0 ? <p className="modal-sub">{t.historyEmpty}</p> : (
            <div className="stat-list">
              {stats.perSubject.map(([name, count], i) => (
                <div key={name} className="stat-list-row">
                  <span className="stat-list-name">{name}</span>
                  <Bar value={count} max={maxSubject} color={['var(--accent)', 'var(--primary)', 'var(--success)', 'var(--danger)'][i % 4]} />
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
              {stats.perKind.map(([kind, count], i) => (
                <div key={kind} className="stat-list-row">
                  <span className="stat-list-name">{kind}</span>
                  <Bar value={count} max={maxKind} color={['var(--accent)', 'var(--primary)', 'var(--success)', 'var(--danger)'][i % 4]} />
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
