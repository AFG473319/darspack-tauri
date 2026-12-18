// One ordered stack of Escape-answering layers (detail pane, dialogs,
// menus, dropdowns, suggestion panels). Window keydown capture runs
// once and only the topmost layer answers Escape, so nested surfaces
// close one layer at a time instead of every open surface at once.
import { useEffect, useRef } from 'react';

export type KeyLayerKind = 'detail' | 'modal' | 'menu' | 'dropdown' | 'suggest';

type Layer = { id: number; kind: KeyLayerKind; onEscape: () => void };

export type KeyLayerHandle = {
  /** False when another layer was opened above this one. */
  isTop: () => boolean;
  /** Remove this layer; idempotent. */
  release: () => void;
};

const layers: Layer[] = [];
let nextId = 1;

function onWindowKeyDown(e: KeyboardEvent): void {
  if (e.key !== 'Escape' && e.code !== 'Escape') return;
  const top = layers[layers.length - 1];
  if (!top) return;
  e.preventDefault();
  e.stopPropagation();
  top.onEscape();
}

function ensureListener(): void {
  if (layers.length === 1) {
    window.addEventListener('keydown', onWindowKeyDown, true);
  }
}

function maybeStopListener(): void {
  if (layers.length === 0) {
    window.removeEventListener('keydown', onWindowKeyDown, true);
  }
}

export function pushKeyLayer(kind: KeyLayerKind, onEscape: () => void): KeyLayerHandle {
  const layer: Layer = { id: nextId++, kind, onEscape };
  layers.push(layer);
  ensureListener();
  let released = false;
  return {
    isTop: () => layers[layers.length - 1]?.id === layer.id,
    release: () => {
      if (released) return;
      released = true;
      const at = layers.findIndex((item) => item.id === layer.id);
      if (at >= 0) layers.splice(at, 1);
      maybeStopListener();
    },
  };
}

/** True while a non-detail surface (dialog, menu, dropdown, suggestions)
 *  is open above the shell. */
export function hasBlockingKeyLayer(): boolean {
  return layers.some((layer) => layer.kind !== 'detail');
}

/** React hook: keeps one layer registered while `enabled` is true, with
 *  the latest escape callback. */
export function useKeyLayer(
  kind: KeyLayerKind,
  onEscape: () => void,
  enabled = true,
): { current: KeyLayerHandle | null } {
  const callbackRef = useRef(onEscape);
  callbackRef.current = onEscape;
  const handleRef = useRef<KeyLayerHandle | null>(null);
  useEffect(() => {
    if (!enabled) return undefined;
    const handle = pushKeyLayer(kind, () => callbackRef.current());
    handleRef.current = handle;
    return () => {
      handle.release();
      if (handleRef.current === handle) handleRef.current = null;
    };
  }, [kind, enabled]);
  return handleRef;
}
