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
  disabled = false,
}: {
  options: { value: T; label: string }[];
  value: T;
  onChange: (v: T) => void;
  layoutId: string;
  ariaLabel: string;
  disabled?: boolean;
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
            disabled={disabled}
            onClick={() => onChange(opt.value)}
          >
            {active && (
              <motion.span
                layoutId={layoutId}
                className="segmented-pill"
                transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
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
  operationBusy = false,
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
  /** A shell-level operation is running; library-changing controls stay off. */
  operationBusy?: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const controlsDisabled = busy || operationBusy;
  const destInput = (): HTMLInputElement | null =>
    document.getElementById('relocate-dest') as HTMLInputElement | null;
  const runLocationChange = async (
    action: (dest: string) => Promise<boolean>,
  ): Promise<void> => {
    const el = destInput();
    const dest = el?.value.trim() ?? '';
    if (!dest || controlsDisabled) return;
    setBusy(true);
    try {
      const ok = await action(dest);
      if (ok && el) el.value = '';
    } finally {
      setBusy(false);
    }
  };
  const chooseFolder = async (): Promise<void> => {
    if (controlsDisabled) return;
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
      <h1 className="screen-title">{t.settingsTitle}</h1>

      <section className="settings-card">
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
                      transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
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
            disabled={controlsDisabled}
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
      </section>

      <section className="settings-card">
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
          className="about-link"
          href="https://github.com/AFG473319/darspack-tauri"
          target="_blank"
          rel="noreferrer"
        >
          <Icon name="external-link" size={15} />
          github.com/AFG473319/darspack-tauri
        </a>
        <div className="relocate-block">
          <div className="setting-label">{t.relocationTitle}</div>
          <p className="modal-sub">{t.relocationHint}</p>
          <input id="relocate-dest" placeholder={libraryPath} dir="ltr" disabled={controlsDisabled} />
          <div className="relocate-actions">
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              disabled={controlsDisabled}
              onClick={() => void runLocationChange(onRelocate)}
            >
              <Icon name="folder-open" size={15} />
              {t.relocationTitle}
            </button>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              disabled={controlsDisabled}
              onClick={() => void chooseFolder()}
            >
              {t.relocationChoose}
            </button>
          </div>
          <p className="modal-sub">{t.switchLibraryHint}</p>
          <div className="relocate-actions">
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              disabled={controlsDisabled}
              onClick={() => void runLocationChange(onSwitchLibrary)}
            >
              {t.switchLibraryTitle}
            </button>
          </div>
        </div>
        <button
          type="button"
          className="about-link"
          disabled={controlsDisabled}
          onClick={onRestoreBackup}
        >
          <Icon name="rotate-ccw" size={15} />
          {t.restoreBackup}
        </button>
      </section>
    </div>
  );
}
