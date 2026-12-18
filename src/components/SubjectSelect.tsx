// Themed dropdown select (replaces the native <select>, whose popup
// cannot be styled). Button shows an optional field prefix and the
// current choice; the popover lists options with a check on the active
// one and closes on outside click. `block` stretches the button to the
// container width, for use as a form field.
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { motion } from 'motion/react';
import Icon from './Icon';
import { useKeyLayer } from '../lib/key-layers';
import { optionLabelForValue } from '../lib/dropdown';

export type SelectOption = { value: string; label: string };

export default function SubjectSelect({
  options,
  value,
  onChange,
  ariaLabel,
  prefix,
  block = false,
}: {
  options: SelectOption[];
  value: string;
  onChange: (v: string) => void;
  ariaLabel: string;
  /** Quiet label before the value, so a bare "Newest" still reads as sort order. */
  prefix?: string;
  block?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const buttonRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLUListElement | null>(null);
  const [popStyle, setPopStyle] = useState<Record<string, string | number> | null>(null);

  // Escape closes only this dropdown (the topmost open layer) and
  // returns focus to the trigger.
  useKeyLayer(
    'dropdown',
    () => {
      setOpen(false);
      buttonRef.current?.focus();
    },
    open,
  );

  // The popover renders in a body portal with fixed coordinates, so a
  // scrolling dialog body cannot clip it; it flips above the trigger
  // when there is not enough space below.
  useEffect(() => {
    if (!open) {
      setPopStyle(null);
      return undefined;
    }
    const update = (): void => {
      const el = buttonRef.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const maxH = 256;
      const spaceBelow = window.innerHeight - rect.bottom - 8;
      const spaceAbove = rect.top - 8;
      const up = spaceBelow < 160 && spaceAbove > spaceBelow;
      const rtl = getComputedStyle(el).direction === 'rtl';
      const style: Record<string, string | number> = {
        position: 'fixed',
        insetInlineStart: 'auto',
        minWidth: rect.width,
        maxWidth: Math.max(160, window.innerWidth - 16),
        maxHeight: Math.max(80, Math.min(maxH, up ? spaceAbove : spaceBelow)),
        top: up ? 'auto' : rect.bottom + 6,
        bottom: up ? Math.max(8, window.innerHeight - rect.top + 6) : 'auto',
      };
      if (rtl) {
        style.right = Math.max(8, window.innerWidth - rect.right);
        style.left = 'auto';
      } else {
        style.left = Math.max(8, Math.min(rect.left, window.innerWidth - 8));
        style.right = 'auto';
      }
      setPopStyle(style);
    };
    update();
    window.addEventListener('resize', update);
    window.addEventListener('scroll', update, true);
    return () => {
      window.removeEventListener('resize', update);
      window.removeEventListener('scroll', update, true);
    };
  }, [open]);

  const focusOption = (delta: 1 | -1): void => {
    const items = popRef.current?.querySelectorAll<HTMLButtonElement>('.dropdown-opt');
    if (!items || items.length === 0) return;
    const activeIndex = [...items].findIndex((el) => el === document.activeElement);
    const next =
      activeIndex < 0
        ? delta === 1
          ? 0
          : items.length - 1
        : (activeIndex + delta + items.length) % items.length;
    items[next]?.focus();
  };

  const onOptionKeyDown = (e: ReactKeyboardEvent<HTMLButtonElement>): void => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      focusOption(1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      focusOption(-1);
    }
  };

  return (
    <div className={`dropdown-wrap subject-select-wrap ${block ? 'dropdown-block' : ''}`}>
      <button
        ref={buttonRef}
        type="button"
        className="dropdown-btn"
        onClick={() => setOpen((o) => !o)}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            if (open) focusOption(1);
            else setOpen(true);
          } else if (open && e.key === 'ArrowUp') {
            e.preventDefault();
            focusOption(-1);
          }
        }}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
      >
        <span className="dropdown-label">
          {prefix && <span className="dropdown-prefix">{prefix}</span>}
          <span className="dropdown-value">{optionLabelForValue(options, value)}</span>
        </span>
        <motion.span
          animate={{ rotate: open ? 180 : 0 }}
          transition={{ duration: 0.15, ease: 'easeOut' }}
          style={{ display: 'inline-flex' }}
        >
          <Icon name="chevron-down" size={15} />
        </motion.span>
      </button>

      {open && (
        <div className="ctx-overlay-soft" onClick={() => setOpen(false)} />
      )}
      {open &&
        popStyle &&
        createPortal(
          <motion.ul
            ref={popRef}
            role="listbox"
            aria-label={ariaLabel}
            className="dropdown-pop"
            style={popStyle}
            initial={{ opacity: 0, y: -4 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.12, ease: 'easeOut' }}
          >
            {options.map((opt) => (
              <li key={opt.value}>
                <button
                  type="button"
                  role="option"
                  aria-selected={opt.value === value}
                  className={`dropdown-opt ${opt.value === value ? 'on' : ''}`}
                  onKeyDown={onOptionKeyDown}
                  onClick={() => {
                    onChange(opt.value);
                    setOpen(false);
                    buttonRef.current?.focus();
                  }}
                >
                  <span className="dropdown-opt-check">
                    {opt.value === value && <Icon name="check" size={14} />}
                  </span>
                  <span>{opt.label}</span>
                </button>
              </li>
            ))}
          </motion.ul>,
          document.body,
        )}
    </div>
  );
}
