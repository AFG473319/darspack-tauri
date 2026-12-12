// Package verify report (بررسی بسته): the exact missing/corrupt/extra
// list from the core verifier. Verification never repairs anything —
// the recipient decides what to do.
import { motion } from 'motion/react';
import Icon from './Icon';
import type { Strings } from '../i18n';
import type { VerifyReport } from '../lib/types';

export default function VerifyModal({
  t,
  report,
  onClose,
}: {
  t: Strings;
  report: VerifyReport;
  onClose: () => void;
}) {
  return (
    <motion.div
      className="modal-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label={t.verifyPackage}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(30rem, 94vw)' }}
        initial={{ opacity: 0, y: 24, scale: 0.97 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 12, scale: 0.98 }}
        transition={{ type: 'spring', stiffness: 320, damping: 30 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.verifyPackage}</h2>
        </div>

        <div className="modal-body">
          {report.ok ? (
            <div
              className="flag-box"
              style={{
                marginTop: 0,
                background: 'var(--success-soft)',
                borderColor: 'var(--success)',
              }}
            >
              <div className="flag-box-title" style={{ color: 'var(--success)' }}>
                <Icon name="circle-check" size={16} />
                {t.verifyOk}
              </div>
            </div>
          ) : (
            <div className="flag-box flag-box-conflict" style={{ marginTop: 0 }}>
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.verifyProblems}
              </div>
              <ul className="verify-list">
                {report.problems.map((problem, i) => (
                  <li key={i} dir="auto">
                    {problem}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-primary" onClick={onClose}>
            {t.close}
          </button>
        </div>
      </motion.div>
    </motion.div>
  );
}
