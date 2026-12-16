// Keyboard shortcut matching by physical key position (`code`), so the
// shortcuts keep working under a non-Latin keyboard layout where the
// produced character (`key`) differs from the Latin letter.

export type ShortcutAction = 'search' | 'addFiles' | 'editDetails' | 'help' | 'refresh' | 'escape';

export type ShortcutEventLike = {
  code?: string;
  key?: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
};

export function shortcutForEvent(e: ShortcutEventLike): ShortcutAction | null {
  if (e.key === 'Escape' || e.code === 'Escape') return 'escape';
  if (e.code === 'F1' || e.key === 'F1') return 'help';
  if (e.code === 'F5' || e.key === 'F5') return 'refresh';
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return null;
  switch (e.code) {
    case 'KeyF':
      return 'search';
    case 'KeyO':
      return 'addFiles';
    case 'KeyE':
      return 'editDetails';
    default:
      return null;
  }
}
