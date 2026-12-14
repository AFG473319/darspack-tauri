// Settings: appearance families, light/dark, font size, language, about.
//
// Family cards show a live mini-preview painted with that family's own
// tokens; the selected ring slides between cards (layoutId). Everything
// here writes straight to App state (persisted in localStorage) — the UI
// repaints instantly, which is half the delight of the screen.
import { useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { FAMILIES, FAMILY_ORDER } from '../theme';
import type { FamilyId } from '../theme';
import type { Strings, Lang } from '../i18n';
import type { ModeSetting } from '../lib/types';

function Segmented<T extends string>({
  options,
  value,
  onChange,
  layoutId,
  ariaLabel,
}: {
  options: { value: T; label: string }[];
  value: T;
  onChange: (v: T) => void;
  layoutId: string;
  ariaLabel: string;
}) {
  return (
    <div className="segmented" role="radiogroup" aria-label={ariaLabel}>
      {options.map((opt) => {
        const active = value === opt.value;
        return (
          <button
            key={opt.value}
            type="button"
            role="radio"
            aria-checked={active}
            className={`segmented-item ${active ? 'on' : ''}`}
            onClick={() => onChange(opt.value)}
          >
            {active && (
              <motion.span
                layoutId={layoutId}
                className="segmented-pill"
                transition={{ type: 'spring', stiffness: 500, damping: 38 }}
              />
            )}
            <span className="segmented-label">{opt.label}</span>
          </button>
        );
      })}
    </div>
  );
}

export default function SettingsScreen({
  t,
  fa,
  family,
  setFamily,
  mode,
  setMode,
  fontSize,
  setFontSize,
  lang,
  setLang,
  version,
  libraryPath,
  onRestoreBackup,
  detect,
  onDetectChange,
  onRelocate,
  onSwitchLibrary,
  onPickFolder,
}: {
  t: Strings;
  fa: boolean;
  family: FamilyId;
  setFamily: (f: FamilyId) => void;
  mode: ModeSetting;
  setMode: (m: ModeSetting) => void;
  fontSize: number;
  setFontSize: (n: number) => void;
  lang: Lang;
  setLang: (l: Lang) => void;
  version: string;
  libraryPath: string;
  onRestoreBackup: () => void;
  detect: boolean;
  onDetectChange: (b: boolean) => void;
  onRelocate: (dest: string) => Promise<boolean>;
  onSwitchLibrary: (dest: string) => Promise<boolean>;
  onPickFolder: () => Promise<string | null>;
}) {
  const [busy, setBusy] = useState(false);
  const destInput = (): HTMLInputElement | null =>
    document.getElementById('relocate-dest') as HTMLInputElement | null;
  const runLocationChange = async (
    action: (dest: string) => Promise<boolean>,
  ): Promise<void> => {
    const el = destInput();
    const dest = el?.value.trim() ?? '';
    if (!dest || busy) return;
    setBusy(true);
    try {
      const ok = await action(dest);
      if (ok && el) el.value = '';
    } finally {
      setBusy(false);
    }
  };
  const chooseFolder = async (): Promise<void> => {
    if (busy) return;
    setBusy(true);
    try {
      const picked = await onPickFolder();
      const el = destInput();
      if (picked && el) {
        el.value = picked;
        el.focus();
      }
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="screen-pad settings-screen">
      <motion.h1
        className="screen-title"
        initial={{ opacity: 0, y: 12 }}
        animate={{ opacity: 1, y: 0 }}
      >
        {t.settingsTitle}
      </motion.h1>

      <motion.section
        className="settings-card"
        initial={{ opacity: 0, y: 16 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ delay: 0.05 }}
      >
        <h2 className="settings-heading">
          <Icon name="sparkles" size={17} />
          {t.appearance}
        </h2>

        <div className="setting-block">
          <div className="setting-label">{t.themeFamily}</div>
          <div className="family-grid">
            {FAMILY_ORDER.map((id) => {
              const fam = FAMILIES[id];
              const active = family === id;
              return (
                <button
                  key={id}
                  type="button"
                  className={`family-card ${active ? 'on' : ''}`}
                  onClick={() => setFamily(id)}
                  aria-pressed={active}
                >
                  {active && (
                    <motion.span
                      layoutId="family-ring"
                      className="family-ring"
                      transition={{ type: 'spring', stiffness: 420, damping: 34 }}
                    />
                  )}
                  <span
                    className="family-preview"
                    style={{ backgroundColor: fam.dark.bg, borderColor: fam.dark.border }}
                  >
                    <span
                      className="family-preview-bar"
                      style={{ backgroundColor: fam.dark.surface }}
                    >
                      <span
                        className="family-preview-dot"
                        style={{ backgroundColor: fam.swatch }}
                      />
                      <span
                        className="family-preview-line"
                        style={{ backgroundColor: fam.dark.muted }}
                      />
                    </span>
                    <span
                      className="family-preview-row"
                      style={{ backgroundColor: fam.dark.surface2 }}
                    />
                    <span
                      className="family-preview-row short"
                      style={{ backgroundColor: fam.dark.surface2 }}
                    />
                  </span>
                  <span className="family-name">
                    {lang === 'fa' ? fam.labelFa : fam.labelEn}
                  </span>
                </button>
              );
            })}
          </div>
        </div>

        <div className="setting-block">
          <div className="setting-label">{t.themeMode}</div>
          <Segmented<ModeSetting>
            layoutId="mode-pill"
            ariaLabel={t.themeMode}
            value={mode}
            onChange={setMode}
            options={[
              { value: 'dark', label: t.modeDark },
              { value: 'light', label: t.modeLight },
              { value: 'system', label: t.modeSystem },
            ]}
          />
        </div>

        <div className="setting-block">
          <div className="setting-label">{t.fontSize}</div>
          <div className="font-size-row">
            <input
              type="range"
              min="13"
              max="19"
              step="1"
              value={fontSize}
              onChange={(e) => setFontSize(Number(e.target.value))}
              aria-label={t.fontSize}
            />
            <span className="font-size-preview" style={{ fontSize: `${fontSize}px` }}>
              {fa ? 'نمونه‌ی متن فارسی' : 'Sample text'}
            </span>
          </div>
        </div>

        <div className="setting-block">
          <div className="setting-label">{t.language}</div>
          <Segmented<Lang>
            layoutId="lang-pill"
            ariaLabel={t.language}
            value={lang}
            onChange={setLang}
            options={[
              { value: 'fa', label: t.languageFa },
              { value: 'en', label: t.languageEn },
            ]}
          />
        </div>

        <div className="setting-block">
          <div className="setting-label">{t.detectFromContent}</div>
          <Segmented
            layoutId="detect-pill"
            ariaLabel={t.detectFromContent}
            value={detect ? 'on' : 'off'}
            onChange={(v: string) => onDetectChange(v === 'on')}
            options={[
              { value: 'on', label: t.detectOn },
              { value: 'off', label: t.detectOff },
            ]}
          />
        </div>

        <p className="settings-note">
          <Icon name="info" size={15} />
          {t.motionNote}
        </p>
      </motion.section>

      <motion.section
        className="settings-card"
        initial={{ opacity: 0, y: 16 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ delay: 0.12 }}
      >
        <h2 className="settings-heading">
          <Icon name="bookmark" size={17} />
          {t.about}
        </h2>
        <dl className="about-list">
          <div>
            <dt>{t.appName}</dt>
            <dd>
              {t.version} {version || '…'}
            </dd>
          </div>
          <div>
            <dt>{t.libraryPath}</dt>
            <dd className="mono" dir="ltr">
              {libraryPath || '…'}
            </dd>
          </div>
        </dl>
        <a
          className="btn btn-ghost about-link"
          href="https://github.com/AFG473319/darspack-tauri"
          target="_blank"
          rel="noreferrer"
        >
          <Icon name="external-link" size={16} />
          github.com/AFG473319/darspack-tauri
        </a>
        <div className="relocate-block">
          <div className="setting-label">{t.relocationTitle}</div>
          <p className="modal-sub">{t.relocationHint}</p>
          <input
            id="relocate-dest"
            placeholder={libraryPath}
            dir="ltr"
            disabled={busy}
            style={{ width: '100%', marginBottom: '0.6rem' }}
          />
          <button
            type="button"
            className="btn btn-ghost"
            disabled={busy}
            onClick={() => void runLocationChange(onRelocate)}
          >
            <Icon name="folder-open" size={16} />
            {t.relocationTitle}
          </button>
          <button
            type="button"
            className="btn btn-ghost"
            disabled={busy}
            style={{ marginInlineStart: '0.4rem' }}
            onClick={() => void chooseFolder()}
          >
            {t.relocationChoose}
          </button>
          <p className="modal-sub" style={{ marginTop: '0.9rem' }}>
            {t.switchLibraryHint}
          </p>
          <button
            type="button"
            className="btn btn-ghost"
            disabled={busy}
            onClick={() => void runLocationChange(onSwitchLibrary)}
          >
            {t.switchLibraryTitle}
          </button>
        </div>
        <button
          type="button"
          className="btn btn-ghost about-link"
          style={{ marginTop: '0.7rem' }}
          onClick={onRestoreBackup}
        >
          <Icon name="rotate-ccw" size={16} />
          {t.restoreBackup}
        </button>
      </motion.section>
    </div>
  );
}
