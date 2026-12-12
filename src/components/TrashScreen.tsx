// Trash (زباله): files deleted from the library wait here with their
// metadata sidecars before any permanent purge. Milestone 1 lists what
// is waiting (usually nothing yet — restore arrives in milestone 2).
import { motion } from 'motion/react';
import Icon from './Icon';
import { KindBadge } from './ui';
import { formatSize, formatDateJalali } from '../lib/format';
import type { Strings } from '../i18n';
import type { TrashEntry } from '../lib/types';

export default function TrashScreen({
  t,
  fa,
  entries,
}: {
  t: Strings;
  fa: boolean;
  entries: TrashEntry[] | null;
}) {
  if (!entries) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.trashTitle}</h1>
        <div className="skeleton-list" aria-hidden="true">
          {[0, 1, 2].map((i) => (
            <div key={i} className="skeleton-row" />
          ))}
        </div>
      </div>
    );
  }

  if (entries.length === 0) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.trashTitle}</h1>
        <motion.div
          className="empty-box"
          initial={{ opacity: 0, y: 16 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ type: 'spring', stiffness: 280, damping: 28 }}
        >
          <motion.span
            className="empty-box-icon"
            animate={{ rotate: [-3, 3, -3] }}
            transition={{ duration: 4.5, repeat: Infinity, ease: 'easeInOut' }}
          >
            <Icon name="trash-2" size={34} />
          </motion.span>
          <h2>{t.trashEmptyTitle}</h2>
          <p>{t.trashEmptyBody}</p>
        </motion.div>
      </div>
    );
  }

  return (
    <div className="screen-pad">
      <h1 className="screen-title">{t.trashTitle}</h1>
      <ul className="trash-rows">
        {entries.map((entry, i) => (
          <motion.li
            key={`${entry.storedName}-${entry.originalName}`}
            className="trash-row"
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ delay: i * 0.05 }}
          >
            <span className="trash-row-main">
              <span className="trash-row-name">{entry.originalName}</span>
              <span className="trash-row-meta">
                {entry.subjectName && <span>{entry.subjectName}</span>}
                {entry.kind && <KindBadge kind={entry.kind} />}
                <span>{formatSize(entry.sizeBytes, fa)}</span>
                {entry.deletedAt && (
                  <span>
                    {t.deletedAt}: {formatDateJalali(entry.deletedAt, fa)}
                  </span>
                )}
              </span>
            </span>
          </motion.li>
        ))}
      </ul>
    </div>
  );
}
