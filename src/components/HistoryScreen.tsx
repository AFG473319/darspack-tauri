// Activity history (تاریخچه): the database's activity_log, newest first.
import { motion } from 'motion/react';
import Icon from './Icon';
import { formatDateJalali } from '../lib/format';
import type { Strings } from '../i18n';
import type { ActivityEntry } from '../lib/types';

const ACTION_LABELS: Record<string, [string, string]> = {
  import: ['افزودن فایل', 'Import'],
  import_package: ['وارد کردن بسته', 'Package import'],
  web_upload: ['آپلود از گوشی', 'Phone upload'],
  edit: ['ویرایش جزئیات', 'Edit metadata'],
  mcp_classify: ['دستهبندی توسط عامل', 'Agent classify'],
  mcp_export: ['خروجی بسته', 'Package export'],
  mcp_backup: ['پشتیبان', 'Backup'],
  delete_to_trash: ['انتقال به زباله', 'Move to trash'],
  restore_from_trash: ['بازیابی از زباله', 'Restore from trash'],
  purge_trash: ['حذف دائمی', 'Permanent delete'],
  sync_meta: ['همگامسازی فراداده', 'Metadata sync'],
  seed_sample: ['کتابخانهی نمونه', 'Sample library'],
  migrate: ['بهروزرسانی پایگاه داده', 'Schema migration'],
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
        <div className="empty-box" style={{ marginTop: '1rem' }}>
          <Icon name="history" size={30} />
          <h2>{t.historyEmpty}</h2>
        </div>
      </div>
    );
  }

  return (
    <div className="screen-pad">
      <h1 className="screen-title">{t.historyTitle}</h1>
      <ul className="history-list">
        {entries.map((entry, i) => {
          const pair = ACTION_LABELS[entry.action] ?? [entry.action, entry.action];
          return (
            <motion.li
              key={entry.id}
              className="history-row"
              initial={{ opacity: 0, y: 8 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ delay: Math.min(i * 0.02, 0.3) }}
            >
              <span className="history-dot" />
              <span className="history-main">
                <span className="history-label">{fa ? pair[0] : pair[1]}</span>
                {entry.detail && <span className="history-detail" dir="auto">{entry.detail}</span>}
              </span>
              <span className="history-time">{formatDateJalali(entry.ts, fa)}</span>
            </motion.li>
          );
        })}
      </ul>
    </div>
  );
}
