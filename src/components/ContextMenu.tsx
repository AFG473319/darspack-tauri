// Custom right-click menu (the webview's native menu is replaced).
//
// Fixed-position panel at the click point (clamped by the caller),
// themed like every other surface. Closes on outside click, right-click,
// Escape, or scroll. Items are children rendered by the owner screen.
import { useEffect, type ReactNode } from 'react';
import { motion } from 'motion/react';

export default function ContextMenu({
  x,
  y,
  onClose,
  children,
}: {
  x: number;
  y: number;
  onClose: () => void;
  children: ReactNode;
}) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  return (
    <div
      className="ctx-overlay"
      onClick={onClose}
      onContextMenu={(e) => {
        e.preventDefault();
        onClose();
      }}
      onWheel={onClose}
    >
      <motion.div
        className="ctx-menu"
        style={{ left: x, top: y }}
        initial={{ opacity: 0, scale: 0.95, y: 4 }}
        animate={{ opacity: 1, scale: 1, y: 0 }}
        exit={{ opacity: 0, scale: 0.97 }}
        transition={{ duration: 0.12 }}
        onClick={(e) => e.stopPropagation()}
        onContextMenu={(e) => e.preventDefault()}
        role="menu"
      >
        {children}
      </motion.div>
    </div>
  );
}
