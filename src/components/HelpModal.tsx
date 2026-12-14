// Help center (راهنما) — the in-app setup prompt for AI agents, plus
// the keyboard shortcuts, in the user's own words.
import { useEffect, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { getMcpSetupInfo } from '../lib/api';
import type { McpSetupInfo } from '../lib/types';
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
  const [setup, setSetup] = useState<McpSetupInfo | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    getMcpSetupInfo()
      .then((info) => {
        if (alive) setSetup(info);
      })
      .catch(() => {
        if (alive) setLoadFailed(true);
      });
    return () => {
      alive = false;
    };
  }, []);

  const copyText = (key: string, text: string): void => {
    if (!navigator.clipboard?.writeText) return;
    void navigator.clipboard
      .writeText(text)
      .then(() => {
        setCopiedKey(key);
        window.setTimeout(() => {
          setCopiedKey((prev) => (prev === key ? null : prev));
        }, 1800);
      })
      .catch(() => undefined);
  };

  const commandRow = (key: string, label: string, command: string) => (
    <>
      <p className="help-mcp-label">{label}</p>
      <div className="help-mcp-row">
        <code className="help-mcp-cmd">{command}</code>
        <button
          type="button"
          className="icon-btn"
          title={t.helpMcpCopyCommand}
          aria-label={t.helpMcpCopyCommand}
          onClick={() => copyText(key, command)}
        >
          <Icon name={copiedKey === key ? 'check' : 'copy'} size={16} />
        </button>
      </div>
    </>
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
      aria-label={t.helpTitle}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(44rem, 94vw)' }}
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
            {loadFailed ? (
              <p className="help-mcp-note">{t.helpMcpError}</p>
            ) : setup == null ? (
              <p>{t.helpMcpLoading}</p>
            ) : (
              <>
                {!setup.available && (
                  <p className="help-mcp-note">{t.helpMcpUnavailable}</p>
                )}
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => copyText('prompt', setup.prompt)}
                >
                  <Icon name={copiedKey === 'prompt' ? 'check' : 'copy'} size={16} />
                  {copiedKey === 'prompt' ? t.copied : t.helpMcpCopyPrompt}
                </button>
                <pre className="help-code help-mcp-prompt">{setup.prompt}</pre>
                {setup.available && (
                  <>
                    {commandRow('selftest', t.helpMcpVerify, setup.selftestLine)}
                    {commandRow('opencode', t.helpMcpRegisterOpenCode, setup.opencodeAddLine)}
                    {commandRow('claude', t.helpMcpRegisterClaude, setup.claudeAddLine)}
                    <p className="help-mcp-label">{t.helpMcpJson}</p>
                    <div className="help-mcp-row">
                      <pre className="help-code help-mcp-json">{setup.mcpConfigJson}</pre>
                      <button
                        type="button"
                        className="icon-btn"
                        title={t.helpMcpCopyCommand}
                        aria-label={t.helpMcpCopyCommand}
                        onClick={() => copyText('json', setup.mcpConfigJson)}
                      >
                        <Icon name={copiedKey === 'json' ? 'check' : 'copy'} size={16} />
                      </button>
                    </div>
                  </>
                )}
              </>
            )}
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
