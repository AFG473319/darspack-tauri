// Activity history (تاریخچه): the database's activity_log, newest first.
import Icon from './Icon';
import { formatDateJalali } from '../lib/format';
import type { Strings } from '../i18n';
import type { ActivityEntry } from '../lib/types';

const ACTION_LABELS: Record<string, [string, string]> = {
  import: ['افزودن فایل', 'Import'],
  import_package: ['وارد کردن بسته', 'Package import'],
  web_upload: ['آپلود از گوشی', 'Phone upload'],
  edit: ['ویرایش جزئیات', 'Edit metadata'],
  mcp_classify: ['دسته‌بندی توسط عامل', 'Agent classify'],
  mcp_export: ['خروجی بسته', 'Package export'],
  mcp_backup: ['پشتیبان', 'Backup'],
  delete_to_trash: ['انتقال به زباله', 'Move to trash'],
  restore_from_trash: ['بازیابی از زباله', 'Restore from trash'],
  purge_trash: ['حذف دائمی', 'Permanent delete'],
  sync_meta: ['همگام‌سازی فراداده', 'Metadata sync'],
  seed_sample: ['کتابخانه‌ی نمونه', 'Sample library'],
  migrate: ['به‌روزرسانی پایگاه داده', 'Schema migration'],
  relocate: ['جابه‌جایی کتابخانه', 'Library relocation'],
  feedback: ['بازخورد', 'Feedback'],
};

export default function HistoryScreen({
  t,
  fa,
  entries,
}: {
  t: Strings;
  fa: boolean;
  entries: ActivityEntry[] | null;
}) {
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

  if (entries.length === 0) {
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

  return (
    <div className="screen-pad">
      <h1 className="screen-title">{t.historyTitle}</h1>
      <ul className="history-list">
        {entries.map((entry) => {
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
    </div>
  );
}
