// First-run state shown when the library has no files yet.
//
// One text-led panel marked by the bookmark accent, with the action
// that matters first: adding files. The sample library stays as a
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
      <div className="empty-panel">
        <h1 className="empty-title">{t.emptyTitle}</h1>
        <p className="empty-body">{t.emptyBody}</p>

        <div className="empty-actions">
          <button type="button" className="btn btn-primary btn-hero" onClick={onAddFiles} disabled={busy} aria-busy={busy || undefined}>
            <Icon name="upload" size={17} />
            {t.addFiles}
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-hero"
            onClick={onSeed}
            disabled={seeding || busy}
          >
            <Icon name="book-open" size={17} />
            {seeding ? t.opening : t.seedSample}
          </button>
        </div>

        <p className="empty-hint">{t.seedSampleHint}</p>
      </div>
    </div>
  );
}
