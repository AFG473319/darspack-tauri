import { afterEach, describe, expect, it } from 'vitest';
import { detailNavigationAllowed, registerDetailGuard } from './detail-guard';

afterEach(() => {
  registerDetailGuard(null);
});

describe('detailNavigationAllowed', () => {
  it('allows navigation when no pane is open', () => {
    expect(detailNavigationAllowed()).toBe(true);
  });

  it('defers to the registered guard', () => {
    const answers = [false, true];
    registerDetailGuard(() => answers.shift() ?? true);
    expect(detailNavigationAllowed()).toBe(false);
    expect(detailNavigationAllowed()).toBe(true);
  });

  it('allows navigation again once the guard is cleared', () => {
    registerDetailGuard(() => false);
    expect(detailNavigationAllowed()).toBe(false);
    registerDetailGuard(null);
    expect(detailNavigationAllowed()).toBe(true);
  });
});
