// First-run hero shown when the library has no files yet.
//
// A little living scene — the saffron bookmark sways over stacked paper
// sheets while soft shapes float — above the one action that matters:
// seeding the sample library so the app can be seen working at once.
import { motion } from 'motion/react';
import Icon from './Icon';
import type { Strings } from '../i18n';

export default function EmptyState({
  t,
  onSeed,
  seeding,
  onAddFiles,
}: {
  t: Strings;
  onSeed: () => void;
  seeding: boolean;
  onAddFiles: () => void;
}) {
  return (
    <div className="empty-state">
      <div className="empty-scene" aria-hidden="true">
        <motion.div
          className="paper paper-a"
          animate={{ y: [0, -8, 0], rotate: [-2, -1.2, -2] }}
          transition={{ duration: 6, repeat: Infinity, ease: 'easeInOut' }}
        />
        <motion.div
          className="paper paper-b"
          animate={{ y: [0, -12, 0], rotate: [1.5, 2.4, 1.5] }}
          transition={{ duration: 7, repeat: Infinity, ease: 'easeInOut', delay: 0.6 }}
        />
        <motion.div
          className="empty-bookmark"
          animate={{ rotate: [-2.2, 2.2, -2.2] }}
          transition={{ duration: 5.2, repeat: Infinity, ease: 'easeInOut' }}
        >
          <Icon name="bookmark" size={64} />
        </motion.div>
        <motion.span
          className="float-dot dot-a"
          animate={{ y: [0, -14, 0], opacity: [0.5, 0.9, 0.5] }}
          transition={{ duration: 4.4, repeat: Infinity, ease: 'easeInOut' }}
        />
        <motion.span
          className="float-dot dot-b"
          animate={{ y: [0, 10, 0], opacity: [0.4, 0.8, 0.4] }}
          transition={{ duration: 5.6, repeat: Infinity, ease: 'easeInOut', delay: 1 }}
        />
      </div>

      <motion.h1
        className="empty-title"
        initial={{ opacity: 0, y: 18 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ delay: 0.1, type: 'spring', stiffness: 260, damping: 26 }}
      >
        {t.emptyTitle}
      </motion.h1>
      <motion.p
        className="empty-body"
        initial={{ opacity: 0, y: 18 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ delay: 0.18, type: 'spring', stiffness: 260, damping: 26 }}
      >
        {t.emptyBody}
      </motion.p>

      <motion.div
        className="empty-actions"
        initial={{ opacity: 0, y: 18 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ delay: 0.26, type: 'spring', stiffness: 260, damping: 26 }}
      >
        <motion.button
          type="button"
          className="btn btn-primary btn-hero"
          onClick={onAddFiles}
          whileHover={{ scale: 1.04 }}
          whileTap={{ scale: 0.96 }}
        >
          <Icon name="upload" size={19} />
          {t.addFiles}
        </motion.button>
        <motion.button
          type="button"
          className="btn btn-ghost btn-hero"
          onClick={onSeed}
          disabled={seeding}
          whileHover={{ scale: 1.03 }}
          whileTap={{ scale: 0.96 }}
        >
          <Icon name="sparkles" size={19} />
          {seeding ? t.opening : t.seedSample}
        </motion.button>
      </motion.div>

      <motion.p
        className="empty-hint"
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        transition={{ delay: 0.4 }}
      >
        {t.seedSampleHint}
      </motion.p>
    </div>
  );
}
