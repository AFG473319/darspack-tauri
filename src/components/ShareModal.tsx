// LAN sharing window (اشتراک‌گذاری در شبکه): start/stop the phone
// server, show its PIN and addresses, and the QR code a phone scans
// to open the library. The PIN is never inside the QR.
import { useCallback, useEffect, useRef, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import * as api from '../lib/api';
import { formatRemaining } from '../lib/format';
import type { Strings } from '../i18n';
import type { LanInfo } from '../lib/types';

function isSameLanInfo(a: LanInfo, b: LanInfo): boolean {
  return (
    a.running === b.running &&
    a.pin === b.pin &&
    a.port === b.port &&
    a.autoStop === b.autoStop &&
    a.expiresAt === b.expiresAt &&
    a.qrSvg === b.qrSvg &&
    a.urls.length === b.urls.length &&
    a.urls.every((url, i) => url === b.urls[i])
  );
}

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

  // Latest status and callback in refs, so polling can compare against
  // the current values without re-subscribing on every render.
  const infoRef = useRef<LanInfo | null>(null);
  const busyRef = useRef(false);
  const mountedRef = useRef(false);
  const inFlightRef = useRef(false);
  const copyTimerRef = useRef<number | null>(null);
  const onLanChangeRef = useRef(onLanChange);

  useEffect(() => {
    onLanChangeRef.current = onLanChange;
  }, [onLanChange]);

  useEffect(() => {
    infoRef.current = info;
  }, [info]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
    };
  }, []);

  // Read-only refresh: mirrors a changed status (for example the
  // session ending at its auto-stop time) into the modal and the shell
  // banner. It never starts or stops the server.
  const refreshStatus = useCallback(async (): Promise<void> => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    try {
      const next = await api.lanStatus();
      // An explicit start/stop already in flight owns the status; a
      // poll resolving during it may carry an outdated snapshot.
      if (!mountedRef.current || busyRef.current) return;
      const prev = infoRef.current;
      if (prev !== null && isSameLanInfo(prev, next)) return;
      infoRef.current = next;
      setInfo(next);
      onLanChangeRef.current?.(next);
    } catch {
      // Poll failures are ignored; the next tick retries.
    } finally {
      inFlightRef.current = false;
    }
  }, []);

  useEffect(() => {
    const id = window.setInterval(() => void refreshStatus(), 5000);
    return () => window.clearInterval(id);
  }, [refreshStatus]);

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

  // Refresh as soon as the displayed countdown reaches zero instead of
  // waiting for the next poll tick.
  const expiresAt = info?.expiresAt ?? null;
  const expiredNow = armedNow && expiresAt !== null && expiresAt <= nowSec;
  useEffect(() => {
    if (expiredNow) void refreshStatus();
  }, [expiredNow, refreshStatus]);

  const run = async (fn: () => Promise<LanInfo>): Promise<void> => {
    busyRef.current = true;
    setBusy(true);
    setError('');
    try {
      const next = await fn();
      setInfo(next);
      onLanChange?.(next);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const copyUrl = (url: string): void => {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard
        .writeText(url)
        .then(() => {
          if (!mountedRef.current) return;
          setCopiedUrl(url);
          if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
          copyTimerRef.current = window.setTimeout(() => {
            copyTimerRef.current = null;
            setCopiedUrl(null);
          }, 1600);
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
        initial={{ opacity: 0, y: 10, scale: 0.985 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 6, scale: 0.99 }}
        transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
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
