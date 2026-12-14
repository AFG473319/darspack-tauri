// Custom window title bar (the app draws its own instead of the OS one).
//
// The window runs without native decorations, so this bar is the only
// top edge: drag region, app name, and the three window buttons. Its
// colours come from the same theme tokens as the rest of the shell, so
// it follows the active family/light-dark choice instead of the OS
// title-bar colour. Buttons sit at the physical right edge (Windows
// convention) in both languages.
import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import Icon from './Icon';
import { IS_TAURI } from '../lib/api';
import logoUrl from '../assets/logo.png';
import type { Strings } from '../i18n';

function MinimizeGlyph() {
  return (
    <svg width="13" height="13" viewBox="0 0 13 13" aria-hidden="true">
      <path d="M1.5 6.5h10" stroke="currentColor" strokeWidth="1" />
    </svg>
  );
}

function MaximizeGlyph() {
  return (
    <svg width="13" height="13" viewBox="0 0 13 13" aria-hidden="true">
      <rect
        x="1.5"
        y="1.5"
        width="10"
        height="10"
        fill="none"
        stroke="currentColor"
        strokeWidth="1"
      />
    </svg>
  );
}

function RestoreGlyph() {
  // The rear square is drawn only outside the front square, so no
  // stroke crosses the front square's interior.
  return (
    <svg width="13" height="13" viewBox="0 0 13 13" aria-hidden="true">
      <path
        d="M4.5 4.5V1.5H11.5V8.5H8.5"
        fill="none"
        stroke="currentColor"
        strokeWidth="1"
      />
      <rect
        x="1.5"
        y="4.5"
        width="7"
        height="7"
        fill="none"
        stroke="currentColor"
        strokeWidth="1"
      />
    </svg>
  );
}

export default function TitleBar({ t }: { t: Strings }) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!IS_TAURI) return undefined;
    const win = getCurrentWindow();
    let cancelled = false;
    win
      .isMaximized()
      .then((v) => {
        if (!cancelled) setMaximized(v);
      })
      .catch(() => undefined);
    let unlisten: (() => void) | undefined;
    win
      .onResized(async () => {
        try {
          setMaximized(await win.isMaximized());
        } catch {
          // window gone during shutdown — nothing to update
        }
      })
      .then((u) => {
        unlisten = u;
        if (cancelled) u();
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);

  const toggleMaximize = async (): Promise<void> => {
    if (!IS_TAURI) return;
    const win = getCurrentWindow();
    try {
      await win.toggleMaximize();
      setMaximized(await win.isMaximized());
    } catch {
      // preview/shutdown — ignore
    }
  };

  const act = async (run: () => Promise<void>): Promise<void> => {
    if (!IS_TAURI) return;
    try {
      await run();
    } catch {
      // preview/shutdown — ignore
    }
  };

  return (
    <header className="titlebar">
      <div
        className="titlebar-drag"
        data-tauri-drag-region=""
        onDoubleClick={() => void toggleMaximize()}
      />
      <div className="titlebar-content" dir="ltr" aria-hidden="true">
        <img className="titlebar-logo" src={logoUrl} alt="" />
        <span className="titlebar-name">{t.appName}</span>
      </div>
      <div className="window-controls" dir="ltr">
        <button
          type="button"
          className="win-btn"
          aria-label={t.winMinimize}
          title={t.winMinimize}
          onClick={() => void act(() => getCurrentWindow().minimize())}
        >
          <MinimizeGlyph />
        </button>
        <button
          type="button"
          className="win-btn"
          aria-label={maximized ? t.winRestore : t.winMaximize}
          title={maximized ? t.winRestore : t.winMaximize}
          onClick={() => void toggleMaximize()}
        >
          {maximized ? <RestoreGlyph /> : <MaximizeGlyph />}
        </button>
        <button
          type="button"
          className="win-btn win-close"
          aria-label={t.close}
          title={t.close}
          onClick={() => void act(() => getCurrentWindow().close())}
        >
          <Icon name="x" size={15} />
        </button>
      </div>
    </header>
  );
}
