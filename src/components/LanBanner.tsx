// LAN sharing banner: the auto-off countdown ticks here, inside the
// banner, so the app shell does not re-render every second while
// sharing is on. The one-second timer runs only while an expiry is
// armed.
import { useEffect, useRef, useState } from 'react';
import Icon from './Icon';
import { formatRemaining } from '../lib/format';
import type { Strings } from '../i18n';

export default function LanBanner({
  t,
  fa,
  expiresAt,
  autoStop,
  busy,
  onView,
  onStop,
  onExpire,
}: {
  t: Strings;
  fa: boolean;
  expiresAt: number | null;
  autoStop: boolean;
  busy: boolean;
  onView: () => void;
  onStop: () => void;
  /** Called once when the displayed countdown reaches zero. */
  onExpire?: () => void;
}) {
  const [nowSec, setNowSec] = useState(() => Math.floor(Date.now() / 1000));
  const onExpireRef = useRef(onExpire);
  onExpireRef.current = onExpire;
  const firedForExpiryRef = useRef<number | null>(null);

  // One-second tick so the auto-off countdown visibly counts.
  useEffect(() => {
    if (expiresAt == null || !autoStop) return undefined;
    const id = window.setInterval(
      () => setNowSec(Math.floor(Date.now() / 1000)),
      1000,
    );
    return () => window.clearInterval(id);
  }, [expiresAt, autoStop]);

  // Refresh status as soon as the countdown reaches zero instead of
  // waiting for the next shell poll tick.
  useEffect(() => {
    if (expiresAt == null || !autoStop || !onExpireRef.current) return;
    const current = Math.floor(Date.now() / 1000);
    if (current < expiresAt || firedForExpiryRef.current === expiresAt) return;
    firedForExpiryRef.current = expiresAt;
    onExpireRef.current();
  }, [nowSec, expiresAt, autoStop]);

  return (
    <div className="lan-banner" role="status">
      <span className="lan-banner-dot" aria-hidden="true" />
      <span className="lan-banner-text">
        <strong>{t.lanOnBanner}</strong>
        {expiresAt != null ? (
          <span>
            {t.lanAutoOff}{' '}
            <span className="mono">
              {formatRemaining(expiresAt - nowSec, fa)}
            </span>
          </span>
        ) : (
          !autoStop && <span>{t.lanNoAutoOff}</span>
        )}
      </span>
      <span className="lan-banner-spacer" />
      <button
        type="button"
        className="btn btn-ghost btn-sm"
        onClick={onView}
      >
        {t.lanView}
      </button>
      <button
        type="button"
        className="btn btn-danger btn-sm"
        disabled={busy}
        onClick={onStop}
      >
        <Icon name="x" size={14} />
        {t.shareStop}
      </button>
    </div>
  );
}
