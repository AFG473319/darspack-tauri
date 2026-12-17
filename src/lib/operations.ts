// Shared decisions for the app shell: which views a library load
// failure or load in progress may block, whether a dialog is open,
// and how a data refresh is reported without hiding the outcome of
// the action that triggered it.
import type { ViewId } from './types';
import { errorMessage } from './sequential-save';

/**
 * The full-screen load state for a view, or null when the view itself
 * should render. Settings renders in every load state: it holds the
 * library path and the controls for pointing the app at another
 * folder, which are exactly what is needed when the configured
 * folder cannot be opened. An error outranks the loading placeholder.
 */
export function loadBlockForView(
  view: ViewId,
  loading: boolean,
  hasError: boolean,
): 'error' | 'loading' | null {
  if (view === 'settings') return null;
  if (hasError) return 'error';
  if (loading) return 'loading';
  return null;
}

/** Which dialogs may be open at once, by caller-time state values. */
export type ModalOpenState = {
  bulkOpen: boolean;
  packageOpen: boolean;
  verifyOpen: boolean;
  shareOpen: boolean;
  reviewOpen: boolean;
  helpOpen: boolean;
  feedbackOpen: boolean;
};

/** True when any dialog is open; used to refuse drops and shortcuts. */
export function anyModalOpen(state: ModalOpenState): boolean {
  return (
    state.bulkOpen ||
    state.packageOpen ||
    state.verifyOpen ||
    state.shareOpen ||
    state.reviewOpen ||
    state.helpOpen ||
    state.feedbackOpen
  );
}

export type RefreshResult<T> = { ok: true; value: T } | { ok: false; message: string };

/**
 * Run a refresh and report its failure as a value instead of a
 * rejection, so callers can surface it separately and still act on
 * the outcome of the action that preceded the refresh.
 */
export async function tryRefresh<T>(refresh: () => Promise<T>): Promise<RefreshResult<T>> {
  try {
    return { ok: true, value: await refresh() };
  } catch (e) {
    return { ok: false, message: errorMessage(e) };
  }
}
