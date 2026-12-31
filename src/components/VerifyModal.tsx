// Package verify report (بررسی بسته): the exact missing/corrupt/extra
// list from the core verifier. Verification never repairs anything —
// the recipient decides what to do.
import Icon from './Icon';
import { Modal } from './ui';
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
    <Modal label={t.verifyPackage} closeLabel={t.close} onClose={onClose} style={{ width: 'min(30rem, 94vw)' }}>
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
                {report.problems.slice(0, 20).map((problem, i) => (
                  <li key={i} dir="auto">
                    {problem}
                  </li>
                ))}
              </ul>
              {report.problems.length > 20 && (
                <p>+{report.problems.length - 20} {t.moreItems}</p>
              )}
            </div>
          )}
        </div>

        <div className="modal-foot">
          <button type="button" className="btn btn-primary" onClick={onClose}>
            {t.close}
          </button>
        </div>
    </Modal>
  );
}
