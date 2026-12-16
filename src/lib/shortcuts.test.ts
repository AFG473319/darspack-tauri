import { describe, expect, it } from 'vitest';
import { shortcutForEvent } from './shortcuts';

describe('shortcutForEvent', () => {
  it('matches letter shortcuts by physical code under a Persian layout', () => {
    // On a Persian layout the F/O/E positions produce Persian characters
    // in `key`; `code` still names the physical key.
    expect(shortcutForEvent({ code: 'KeyF', key: 'ا', ctrlKey: true })).toBe('search');
    expect(shortcutForEvent({ code: 'KeyO', key: 'خ', ctrlKey: true })).toBe('addFiles');
    expect(shortcutForEvent({ code: 'KeyE', key: 'ث', metaKey: true })).toBe('editDetails');
  });

  it('does not treat the produced character alone as a shortcut', () => {
    expect(shortcutForEvent({ code: 'KeyG', key: 'f', ctrlKey: true })).toBeNull();
    expect(shortcutForEvent({ code: 'KeyF', key: 'f' })).toBeNull();
    expect(shortcutForEvent({ code: 'KeyF', key: 'f', ctrlKey: true, altKey: true })).toBeNull();
  });

  it('matches function keys and Escape by code', () => {
    expect(shortcutForEvent({ code: 'F1', key: 'F1' })).toBe('help');
    expect(shortcutForEvent({ code: 'F5', key: 'F5' })).toBe('refresh');
    expect(shortcutForEvent({ code: 'Escape', key: 'Escape' })).toBe('escape');
  });
});
