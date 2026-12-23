// Activity history (تاریخچه): the database's activity_log, newest first.
import { useEffect, useState } from 'react';
import Icon from './Icon';
import { formatDateJalali } from '../lib/format';
import type { Strings } from '../i18n';
import type { ActivityEntry } from '../lib/types';

const PAGE_SIZE = 100;

const ACTION_LABELS: Record<string, [string, string]> = {
  import: ['افزودن فایل', 'Import'],
  import_package: ['وارد کردن بسته', 'Package import'],
  web_upload: ['آپلود از گوشی', 'Phone upload'],
  edit: ['ویرایش جزئیات', 'Edit metadata'],
  mcp_classify: ['دسته‌بندی توسط عامل', 'Agent classify'],
  mcp_export: ['خروجی بسته', 'Package export'],
  mcp_backup: ['پشتیبان', 'Backup'],
  delete: ['انتقال به زباله', 'Move to trash'],
  delete_to_trash: ['انتقال به زباله', 'Move to trash'],
  restore: ['بازیابی از زباله', 'Restore from trash'],
  restore_from_trash: ['بازیابی از زباله', 'Restore from trash'],
  delete_trash: ['حذف دائمی', 'Permanent delete'],
  purge_trash: ['حذف دائمی', 'Permanent delete'],
  empty_trash: ['تخلیه‌ی زباله', 'Empty trash'],
  heal: ['بازیابی فایل گم‌شده', 'Heal missing file'],
  sweep: ['پاک‌سازی فایل‌های بی‌مرجع', 'Sweep orphan'],
  sync_meta: ['همگام‌سازی فراداده', 'Metadata sync'],
  seed_sample: ['کتابخانه‌ی نمونه', 'Sample library'],
  migrate: ['به‌روزرسانی پایگاه داده', 'Schema migration'],
  sweep_skip: ['تاخیر در پاک‌سازی', 'Sweep skipped'],
  relocate: ['جابه‌جایی کتابخانه', 'Library relocation'],
  feedback: ['بازخورد', 'Feedback'],
};

export default function HistoryScreen({
  t,
  fa,
  entries,
  loadError = '',
  onRetry,
}: {
  t: Strings;
  fa: boolean;
  entries: ActivityEntry[] | null;
  loadError?: string;
  onRetry?: () => void;
}) {
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  useEffect(() => {
    setVisibleCount(PAGE_SIZE);
  }, [entries]);

  if (!entries && loadError) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.historyTitle}</h1>
        <div className="error-card">
          <span className="error-icon">
            <Icon name="triangle-alert" size={26} />
          </span>
          <h2>{t.loadErrorTitle}</h2>
          <p className="mono" dir="auto">
            {loadError}
          </p>
          {onRetry && (
            <button type="button" className="btn btn-primary" onClick={onRetry}>
              <Icon name="refresh-cw" size={16} />
              {t.retry}
            </button>
          )}
        </div>
      </div>
    );
  }

  if (!entries) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.historyTitle}</h1>
        <div className="skeleton-list" aria-hidden="true">
          {[0, 1, 2, 3].map((i) => <div key={i} className="skeleton-row" />)}
        </div>
      </div>
    );
  }

  const staleNotice = loadError ? (
    <div className="flag-box flag-box-warn" role="alert" style={{ marginTop: 0 }}>
      <div className="flag-box-title">
        <Icon name="triangle-alert" size={15} />
        {t.staleDataNotice}
      </div>
      <p className="mono" dir="auto">{loadError}</p>
      {onRetry && (
        <button type="button" className="btn btn-ghost btn-sm" onClick={onRetry}>
          <Icon name="refresh-cw" size={14} />
          {t.retry}
        </button>
      )}
    </div>
  ) : null;

  if (entries.length === 0 && !loadError) {
    return (
      <div className="screen-pad">
        <h1 className="screen-title">{t.historyTitle}</h1>
        <div className="empty-box">
          <span className="empty-box-icon">
            <Icon name="history" size={26} />
          </span>
          <h2>{t.historyEmpty}</h2>
        </div>
      </div>
    );
  }

  const visible = entries.slice(0, visibleCount);

  return (
    <div className="screen-pad">
      <h1 className="screen-title">{t.historyTitle}</h1>
      {staleNotice}
      {entries.length === 0 && (
        <div className="empty-box">
          <span className="empty-box-icon">
            <Icon name="history" size={26} />
          </span>
          <h2>{t.historyEmpty}</h2>
        </div>
      )}
      <ul className="history-list">
        {visible.map((entry) => {
          const pair = ACTION_LABELS[entry.action] ?? [entry.action, entry.action];
          return (
            <li key={entry.id} className="history-row">
              <span className="history-main">
                <span className="history-label">{fa ? pair[0] : pair[1]}</span>
                {entry.detail && (
                  <span className="history-detail">
                    <bdi>{entry.detail}</bdi>
                  </span>
                )}
              </span>
              <span className="history-time">{formatDateJalali(entry.ts, fa)}</span>
            </li>
          );
        })}
      </ul>
      {visibleCount < entries.length && (
        <div className="list-foot">
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => setVisibleCount((c) => c + PAGE_SIZE)}
          >
            {t.showMore}
          </button>
        </div>
      )}
    </div>
  );
}
