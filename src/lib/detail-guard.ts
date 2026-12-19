// The detail pane registers a navigation guard while it is open:
// leaving the pane by any route asks the same discard question as
// its own close button when the form holds unsaved edits, and a
// save in progress blocks navigation outright.
let guard: (() => boolean) | null = null;

export function registerDetailGuard(next: (() => boolean) | null): void {
  guard = next;
}

/** True when leaving the open detail pane is allowed. */
export function detailNavigationAllowed(): boolean {
  return guard ? guard() : true;
}
