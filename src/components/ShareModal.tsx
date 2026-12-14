// LAN sharing window (اشتراک‌گذاری در شبکه): start/stop the phone
// server, show its PIN and addresses, and the QR code a phone scans
// to open the library. The PIN is never inside the QR.
import { useEffect, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import * as api from '../lib/api';
import { formatRemaining } from '../lib/format';
import type { Strings } from '../i18n';
import type { LanInfo } from '../lib/types';

export default function ShareModal({
  t,
  fa,
  onClose,
  onLanChange,
}: {
  t: Strings;
  fa: boolean;
  onClose: () => void;
  /** Mirrors every start/stop back into the shell banner. */
  onLanChange?: (info: LanInfo) => void;
}) {
  const [info, setInfo] = useState<LanInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [copiedUrl, setCopiedUrl] = useState<string | null>(null);
  // The auto-stop choice made before starting; while running, the
  // session's own `autoStop` is the value that counts.
  const [autoStopPref, setAutoStopPref] = useState(true);
  const [nowSec, setNowSec] = useState(() => Math.floor(Date.now() / 1000));

  useEffect(() => {
    let cancelled = false;
    api
      .lanStatus()
      .then((v) => {
        if (!cancelled) setInfo(v);
      })
      .catch((e: unknown) => {
        if (!cancelled) setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const runningNow = info?.running ?? false;
  const armedNow = runningNow && info?.expiresAt != null;
  useEffect(() => {
    if (!armedNow) return undefined;
    const id = window.setInterval(
      () => setNowSec(Math.floor(Date.now() / 1000)),
      1000,
    );
    return () => window.clearInterval(id);
  }, [armedNow]);

  const run = async (fn: () => Promise<LanInfo>): Promise<void> => {
    setBusy(true);
    setError('');
    try {
      const next = await fn();
      setInfo(next);
      onLanChange?.(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const copyUrl = (url: string): void => {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard
        .writeText(url)
        .then(() => {
          setCopiedUrl(url);
          window.setTimeout(() => setCopiedUrl(null), 1600);
        })
        .catch(() => undefined);
    }
  };

  const running = info?.running ?? false;

  // Before starting this only sets the preference the start carries;
  // while running it flips the live session (PIN and addresses stay).
  const autoStopControl = (
    <label className="share-auto-stop">
      <input
        type="checkbox"
        className="bulk-check"
        checked={running ? (info?.autoStop ?? autoStopPref) : autoStopPref}
        disabled={busy}
        onChange={(e) => {
          const next = e.target.checked;
          if (running) {
            void run(() => api.lanSetAutoStop(next));
          } else {
            setAutoStopPref(next);
          }
        }}
      />
      {t.shareAutoStop}
    </label>
  );

  return (
    <motion.div
      className="modal-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label={t.shareTitle}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(34rem, 94vw)' }}
        initial={{ opacity: 0, y: 24, scale: 0.97 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 12, scale: 0.98 }}
        transition={{ type: 'spring', stiffness: 320, damping: 30 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.shareTitle}</h2>
          <p className="modal-sub">{t.shareHint}</p>
        </div>

        <div className="modal-body share-body">
          {!info ? (
            <p className="modal-sub">{t.loading}</p>
          ) : !running ? (
            <div style={{ textAlign: 'center', paddingBlock: '1rem' }}>
              {autoStopControl}
              <motion.button
                type="button"
                className="btn btn-primary btn-hero"
                disabled={busy}
                style={{ marginTop: '1rem' }}
                onClick={() => void run(() => api.lanStart(autoStopPref))}
                whileHover={{ scale: 1.04 }}
                whileTap={{ scale: 0.96 }}
              >
                <Icon name="share-2" size={19} />
                {t.shareStart}
              </motion.button>
            </div>
          ) : (
            <div className="share-grid">
              <div className="share-side">
                <div className="setting-label" style={{ textAlign: 'center' }}>
                  {t.sharePin}
                </div>
                <div className="share-pin mono" dir="ltr">
                  {info.pin}
                </div>
                {info.expiresAt != null ? (
                  <div className="share-remaining">
                    {t.lanAutoOff}{' '}
                    <span className="mono">
                      {formatRemaining(info.expiresAt - nowSec, fa)}
                    </span>
                  </div>
                ) : (
                  <div className="share-remaining">{t.lanNoAutoOff}</div>
                )}
                {autoStopControl}

                <div className="share-urls">
                  {info.urls.map((url) => (
                    <div key={url} className="share-url-row">
                      <span className="mono" dir="ltr">
                        {url}
                      </span>
                      <button
                        type="button"
                        className="icon-btn"
                        onClick={() => copyUrl(url)}
                        aria-label={t.copied}
                        title={t.copied}
                      >
                        <Icon name={copiedUrl === url ? 'check' : 'copy'} size={16} />
                      </button>
                    </div>
                  ))}
                </div>
              </div>

              {info.qrSvg && (
                <div className="share-qr-wrap">
                  <img
                    className="share-qr"
                    src={`data:image/svg+xml;utf8,${encodeURIComponent(info.qrSvg)}`}
                    alt=""
                  />
                  <div className="share-scan-hint">{t.shareScanHint}</div>
                </div>
              )}
            </div>
          )}
          {error && (
            <p className="modal-sub" style={{ color: 'var(--danger)' }}>
              {error}
            </p>
          )}
          {fa && <span className="sr-only">اشتراک‌گذاری</span>}
        </div>

        <div className="modal-foot">
          {running && (
            <button
              type="button"
              className="btn btn-danger"
              disabled={busy}
              onClick={() => void run(api.lanStop)}
            >
              <Icon name="x" size={16} />
              {t.shareStop}
            </button>
          )}
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t.close}
          </button>
        </div>
      </motion.div>
    </motion.div>
  );
}
