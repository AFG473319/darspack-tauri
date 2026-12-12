// DarsPack Tauri — app shell.
//
// Holds the library snapshot (summary + files from Rust), UI preferences
// (persisted locally), navigation, the detail inspector and toasts.
// Theme tokens are written onto CSS custom properties so family/mode
// switches crossfade through ordinary CSS transitions.
import { useCallback, useEffect, useMemo, useState } from 'react';
import { AnimatePresence, MotionConfig, motion } from 'motion/react';
import Sidebar from './components/Sidebar.jsx';
import LibraryScreen from './components/LibraryScreen.jsx';
import EmptyState from './components/EmptyState.jsx';
import TrashScreen from './components/TrashScreen.jsx';
import SettingsScreen from './components/SettingsScreen.jsx';
import Icon from './components/Icon.jsx';
import { ThemeContext } from './lib/theme-context.js';
import { KIND_COLORS, tokensFor } from './theme.js';
import { stringsFor } from './i18n.js';
import * as api from './lib/api.js';

function loadPref(key, fallback) {
  try {
    const v = localStorage.getItem(key);
    return v == null ? fallback : v;
  } catch {
    return fallback;
  }
}

function savePref(key, value) {
  try {
    localStorage.setItem(key, String(value));
  } catch {
    // storage unavailable (rare) — preference just won't persist
  }
}

function kebab(name) {
  return name.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
}

function SkeletonList() {
  return (
    <div className="screen-pad" aria-hidden="true">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <div key={i} className="skeleton-row" style={{ animationDelay: `${i * 0.08}s` }} />
      ))}
    </div>
  );
}

export default function App() {
  const [lang, setLang] = useState(() => loadPref('dp-lang', 'fa'));
  const [family, setFamily] = useState(() => loadPref('dp-family', 'classic'));
  const [mode, setMode] = useState(() => loadPref('dp-mode', 'dark'));
  const [fontSize, setFontSize] = useState(() => {
    const n = Number(loadPref('dp-font-size', '15'));
    return Number.isFinite(n) ? n : 15;
  });
  const [systemDark, setSystemDark] = useState(
    () => window.matchMedia?.('(prefers-color-scheme: dark)').matches ?? true,
  );

  const [view, setView] = useState('library');
  const [query, setQuery] = useState('');
  const [files, setFiles] = useState([]);
  const [summary, setSummary] = useState(null);
  const [version, setVersion] = useState('');
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [seeding, setSeeding] = useState(false);
  const [detailId, setDetailId] = useState(null);
  const [trashEntries, setTrashEntries] = useState(null);
  const [toasts, setToasts] = useState([]);

  const t = useMemo(() => stringsFor(lang), [lang]);
  const fa = lang === 'fa';
  const effectiveMode = mode === 'system' ? (systemDark ? 'dark' : 'light') : mode;
  const tokens = useMemo(
    () => tokensFor(family, effectiveMode),
    [family, effectiveMode],
  );
  const kindColors = KIND_COLORS[effectiveMode] ?? KIND_COLORS.dark;

  const pushToast = useCallback((message, kind = 'ok') => {
    const id = Date.now() + Math.random();
    setToasts((prev) => [...prev, { id, message, kind }]);
    setTimeout(() => {
      setToasts((prev) => prev.filter((toast) => toast.id !== id));
    }, 3600);
  }, []);

  const boot = useCallback(async () => {
    setLoading(true);
    setError('');
    try {
      const [sum, info] = await Promise.all([api.openLibrary(), api.appInfo()]);
      setSummary(sum);
      setVersion(info.version ?? '');
      const list = await api.listFiles();
      setFiles(list);
    } catch (e) {
      setError(e?.message ?? String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    boot();
  }, [boot]);

  // Persist preferences.
  useEffect(() => savePref('dp-lang', lang), [lang]);
  useEffect(() => savePref('dp-family', family), [family]);
  useEffect(() => savePref('dp-mode', mode), [mode]);
  useEffect(() => savePref('dp-font-size', fontSize), [fontSize]);

  // Language direction.
  useEffect(() => {
    document.documentElement.lang = lang;
    document.documentElement.dir = fa ? 'rtl' : 'ltr';
    document.title = fa ? 'درس‌پک | DarsPack' : 'DarsPack | درس‌پک';
  }, [lang, fa]);

  // Theme tokens + font size onto :root.
  useEffect(() => {
    const root = document.documentElement;
    for (const [key, value] of Object.entries(tokens)) {
      root.style.setProperty(`--${kebab(key)}`, value);
    }
    root.style.fontSize = `${fontSize}px`;
    root.dataset.family = family;
    root.dataset.mode = effectiveMode;
  }, [tokens, fontSize, family, effectiveMode]);

  // Track the system light/dark preference while mode === 'system'.
  useEffect(() => {
    const mq = window.matchMedia?.('(prefers-color-scheme: dark)');
    if (!mq) return undefined;
    const onChange = (e) => setSystemDark(e.matches);
    setSystemDark(mq.matches);
    mq.addEventListener?.('change', onChange);
    return () => mq.removeEventListener?.('change', onChange);
  }, []);

  // Trash loads every time its screen is visited.
  useEffect(() => {
    if (view !== 'trash') return undefined;
    let cancelled = false;
    setTrashEntries(null);
    api
      .listTrash()
      .then((entries) => {
        if (!cancelled) setTrashEntries(entries);
      })
      .catch(() => {
        if (!cancelled) setTrashEntries([]);
      });
    return () => {
      cancelled = true;
    };
  }, [view]);

  useEffect(() => {
    const onKey = (e) => {
      if (e.key === 'Escape') setDetailId(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const handleSeed = async () => {
    setSeeding(true);
    try {
      await api.seedSampleLibrary();
      const [sum, list] = await Promise.all([api.openLibrary(), api.listFiles()]);
      setSummary(sum);
      setFiles(list);
      pushToast(t.saved);
    } catch (e) {
      pushToast(e?.message ?? String(e), 'error');
    } finally {
      setSeeding(false);
    }
  };

  const handleSaveMeta = async (payload) => {
    const updated = await api.updateFileMeta(payload);
    setFiles((prev) =>
      prev.map((f) => (f.id === updated.id ? { ...f, ...updated } : f)),
    );
    api
      .openLibrary()
      .then(setSummary)
      .catch(() => undefined);
    pushToast(t.saved);
    return updated;
  };

  const detailFile = detailId != null ? files.find((f) => f.id === detailId) ?? null : null;
  const isLibraryView = view === 'library' || view === 'unclassified';
  const libraryEmpty = !loading && summary && summary.total === 0;

  const themeValue = useMemo(
    () => ({ tokens, mode: effectiveMode, kindColors }),
    [tokens, effectiveMode, kindColors],
  );

  return (
    <MotionConfig reducedMotion="user">
      <ThemeContext.Provider value={themeValue}>
        <div className="app-shell">
          <Sidebar
            t={t}
            fa={fa}
            view={view}
            onNavigate={(v) => {
              setView(v);
              setDetailId(null);
            }}
            total={summary?.total ?? 0}
            unclassifiedCount={summary?.unclassified ?? 0}
            version={version}
            modeIsDark={effectiveMode === 'dark'}
            onToggleMode={() =>
              setMode(effectiveMode === 'dark' ? 'light' : 'dark')
            }
          />

          <div className="main-col">
            <header className="topbar">
              <span className="topbar-path mono" dir="ltr" title={summary?.libraryPath ?? ''}>
                {summary?.libraryPath ?? '…'}
              </span>
              <span className="topbar-spacer" />
              <span className="topbar-hint">{t.clickFileHint}</span>
              <button
                type="button"
                className="icon-btn"
                onClick={boot}
                aria-label="reload"
                title={t.retry}
              >
                <span className={loading ? 'spin' : ''} style={{ display: 'inline-flex' }}>
                  <Icon name="refresh-cw" size={17} />
                </span>
              </button>
            </header>

            {!api.IS_TAURI && (
              <div className="preview-banner" role="note">
                <Icon name="info" size={15} />
                {t.browserPreview}
              </div>
            )}

            <main className="content">
              <AnimatePresence mode="wait" initial={false}>
                <motion.div
                  key={view}
                  className="screen-anim"
                  initial={{ opacity: 0, y: 14 }}
                  animate={{ opacity: 1, y: 0 }}
                  exit={{ opacity: 0, y: -10 }}
                  transition={{ duration: 0.18, ease: 'easeOut' }}
                >
                  {error && !summary ? (
                    <div className="screen-pad">
                      <div className="error-card">
                        <span className="error-icon">
                          <Icon name="triangle-alert" size={26} />
                        </span>
                        <h2>{t.errorTitle}</h2>
                        <p className="mono" dir="auto">
                          {error}
                        </p>
                        <button type="button" className="btn btn-primary" onClick={boot}>
                          <Icon name="refresh-cw" size={16} />
                          {t.retry}
                        </button>
                      </div>
                    </div>
                  ) : loading ? (
                    <SkeletonList />
                  ) : isLibraryView && libraryEmpty ? (
                    <EmptyState t={t} onSeed={handleSeed} seeding={seeding} />
                  ) : view === 'trash' ? (
                    <TrashScreen t={t} fa={fa} entries={trashEntries} />
                  ) : view === 'settings' ? (
                    <SettingsScreen
                      t={t}
                      fa={fa}
                      family={family}
                      setFamily={setFamily}
                      mode={mode}
                      setMode={setMode}
                      fontSize={fontSize}
                      setFontSize={setFontSize}
                      lang={lang}
                      setLang={setLang}
                      version={version}
                      libraryPath={summary?.libraryPath ?? ''}
                    />
                  ) : (
                    <LibraryScreen
                      t={t}
                      fa={fa}
                      view={view}
                      files={files}
                      summary={summary}
                      detailFile={detailFile}
                      onOpenFile={(file) => setDetailId(file.id)}
                      onCloseDetail={() => setDetailId(null)}
                      onSaveMeta={handleSaveMeta}
                      onJumpToFile={(id) => setDetailId(id)}
                      onNavigate={setView}
                      query={query}
                      setQuery={setQuery}
                    />
                  )}
                </motion.div>
              </AnimatePresence>
            </main>
          </div>

          <div className="toast-stack" aria-live="polite">
            <AnimatePresence>
              {toasts.map((toast) => (
                <motion.div
                  key={toast.id}
                  className={`toast ${toast.kind}`}
                  initial={{ opacity: 0, y: 16, scale: 0.96 }}
                  animate={{ opacity: 1, y: 0, scale: 1 }}
                  exit={{ opacity: 0, y: 8, scale: 0.97 }}
                  transition={{ type: 'spring', stiffness: 380, damping: 30 }}
                >
                  <Icon
                    name={toast.kind === 'error' ? 'triangle-alert' : 'check'}
                    size={16}
                  />
                  <span>{toast.message}</span>
                </motion.div>
              ))}
            </AnimatePresence>
          </div>
        </div>
      </ThemeContext.Provider>
    </MotionConfig>
  );
}
