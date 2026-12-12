// Help center (راهنما) — the in-app setup prompt for AI agents, plus
// the keyboard shortcuts, in the user's own words.
import { motion } from 'motion/react';
import Icon from './Icon';
import type { Strings } from '../i18n';

const SHORTCUTS: [string, string][] = [
  ['Ctrl+F', 'جستجو'],
  ['Ctrl+O', 'افزودن فایل'],
  ['Ctrl+E', 'ویرایش جزئیات'],
  ['Delete', 'انتقال به زباله'],
  ['Enter', 'باز کردن جزئیات'],
  ['F5', 'تازه کردن'],
  ['F1', 'راهنما'],
  ['Esc', 'بستن پنل'],
];

export default function HelpModal({ t, onClose }: { t: Strings; onClose: () => void }) {
  return (
    <motion.div
      className="modal-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label={t.helpTitle}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(38rem, 94vw)' }}
        initial={{ opacity: 0, y: 24, scale: 0.97 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 12, scale: 0.98 }}
        transition={{ type: 'spring', stiffness: 320, damping: 30 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.helpTitle}</h2>
        </div>
        <div className="modal-body">
          <section className="help-section">
            <h3><Icon name="sparkles" size={16} />{t.helpAgent}</h3>
            <p>{t.helpAgentBody}</p>
            <pre className="help-code">darspack-mcp --selftest</pre>
          </section>
          <section className="help-section">
            <h3><Icon name="list" size={16} />{t.helpShortcuts}</h3>
            <div className="shortcut-grid">
              {SHORTCUTS.map(([key, label]) => (
                <div key={key} className="shortcut-row">
                  <kbd>{key}</kbd>
                  <span>{label}</span>
                </div>
              ))}
            </div>
          </section>
        </div>
        <div className="modal-foot">
          <button type="button" className="btn btn-primary" onClick={onClose}>{t.close}</button>
        </div>
      </motion.div>
    </motion.div>
  );
}
