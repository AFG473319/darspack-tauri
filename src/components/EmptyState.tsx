// First-run hero shown when the library has no files yet.
//
// A quiet stack of ruled pages with the saffron bookmark above the one
// action that matters: adding files. The sample library stays as a
// secondary way in, with a line saying what it does.
import Icon from './Icon';
import type { Strings } from '../i18n';

export default function EmptyState({
  t,
  onSeed,
  seeding,
  onAddFiles,
  busy = false,
}: {
  t: Strings;
  onSeed: () => void;
  seeding: boolean;
  onAddFiles: () => void;
  busy?: boolean;
}) {
  return (
    <div className="empty-state">
      <div className="empty-scene" aria-hidden="true">
        <div className="paper paper-a" />
        <div className="paper paper-b" />
        <div className="empty-bookmark">
          <Icon name="bookmark" size={64} />
        </div>
      </div>

      <h1 className="empty-title">{t.emptyTitle}</h1>
      <p className="empty-body">{t.emptyBody}</p>

      <div className="empty-actions">
        <button type="button" className="btn btn-primary btn-hero" onClick={onAddFiles} disabled={busy} aria-busy={busy || undefined}>
          <Icon name="upload" size={18} />
          {t.addFiles}
        </button>
        <button
          type="button"
          className="btn btn-ghost btn-hero"
          onClick={onSeed}
          disabled={seeding || busy}
        >
          <Icon name="sparkles" size={18} />
          {seeding ? t.opening : t.seedSample}
        </button>
      </div>

      <p className="empty-hint">{t.seedSampleHint}</p>
    </div>
  );
}
