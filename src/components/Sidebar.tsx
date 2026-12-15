// Start-side navigation column (right in RTL, left in LTR).
//
// Six stops in two groups: the library stops first, then the
// housekeeping ones separated by a hairline. The active stop carries a
// sliding soft fill (layoutId); counts are quiet badges, except the
// unclassified count, which is the one number that asks for action.
import { motion } from 'motion/react';
import Icon from './Icon';
import { persianDigits } from '../lib/normalize';
import type { Strings } from '../i18n';
import type { ViewId } from '../lib/types';
import logoUrl from '../assets/logo.png';

type NavMsgKey = 'navLibrary' | 'navUnclassified' | 'navTrash' | 'statsTitle' | 'historyTitle' | 'navSettings';

const NAV: { id: ViewId; icon: string; msgKey: NavMsgKey }[] = [
  { id: 'library', icon: 'list', msgKey: 'navLibrary' },
  { id: 'unclassified', icon: 'circle-help', msgKey: 'navUnclassified' },
  { id: 'stats', icon: 'chart-column', msgKey: 'statsTitle' },
  { id: 'history', icon: 'history', msgKey: 'historyTitle' },
  { id: 'trash', icon: 'trash-2', msgKey: 'navTrash' },
  { id: 'settings', icon: 'settings', msgKey: 'navSettings' },
];

function CountBadge({ count, fa, tone }: { count: number; fa: boolean; tone: 'warn' | 'plain' }) {
  if (!count) return null;
  return <span className={`nav-badge ${tone}`}>{fa ? persianDigits(count) : count}</span>;
}

export default function Sidebar({
  t,
  fa,
  view,
  onNavigate,
  total,
  unclassifiedCount,
  version,
  modeIsDark,
  onToggleMode,
  onOpenHelp,
  onOpenFeedback,
}: {
  t: Strings;
  fa: boolean;
  view: ViewId;
  onNavigate: (v: ViewId) => void;
  total: number;
  unclassifiedCount: number;
  version: string;
  modeIsDark: boolean;
  onToggleMode: () => void;
  onOpenHelp: () => void;
  onOpenFeedback: () => void;
}) {
  return (
    <aside className="sidebar">
      <div className="brand">
        <div className="brand-mark" aria-hidden="true">
          <img className="brand-logo" src={logoUrl} alt="" />
        </div>
        <div className="brand-text">
          <div className="brand-name">{t.appName}</div>
        </div>
      </div>

      <nav className="side-nav" aria-label="DarsPack">
        {NAV.map((item) => {
          const active = view === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`nav-item ${active ? 'active' : ''}`}
              onClick={() => onNavigate(item.id)}
              aria-current={active ? 'page' : undefined}
            >
              {active && (
                <motion.span
                  layoutId="nav-active-pill"
                  className="nav-pill"
                  transition={{ duration: 0.18, ease: [0.2, 0, 0, 1] }}
                />
              )}
              <span className="nav-item-icon">
                <Icon name={item.icon} size={18} />
              </span>
              <span className="nav-item-label">{t[item.msgKey]}</span>
              {item.id === 'unclassified' && (
                <CountBadge count={unclassifiedCount} fa={fa} tone="warn" />
              )}
              {item.id === 'library' && total > 0 && (
                <CountBadge count={total} fa={fa} tone="plain" />
              )}
            </button>
          );
        })}
      </nav>

      <div className="sidebar-foot">
        <button
          type="button"
          className="mode-toggle"
          onClick={onOpenHelp}
          aria-label={t.helpTitle}
          title={t.helpTitle}
        >
          <Icon name="circle-help" size={17} />
        </button>
        <button
          type="button"
          className="mode-toggle"
          onClick={onOpenFeedback}
          aria-label={t.feedbackTitle}
          title={t.feedbackTitle}
        >
          <Icon name="message-square" size={17} />
        </button>
        <button
          type="button"
          className="mode-toggle"
          onClick={onToggleMode}
          aria-label="light/dark"
        >
          <span className="mode-toggle-icon">
            <Icon name={modeIsDark ? 'sun' : 'moon'} size={17} />
          </span>
        </button>
        {version && (
          <span className="sidebar-version">
            {t.version} {fa ? persianDigits(version) : version}
          </span>
        )}
      </div>
    </aside>
  );
}
