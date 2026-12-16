// Themed dropdown select (replaces the native <select>, whose popup
// cannot be styled). Button shows an optional field prefix and the
// current choice; the popover lists options with a check on the active
// one and closes on outside click. `block` stretches the button to the
// container width, for use as a form field.
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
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
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const buttonRef = useRef<HTMLButtonElement | null>(null);

  // Escape closes only this dropdown (capture phase, before any
  // dialog or shell handler) and returns focus to the trigger.
  useEffect(() => {
    if (!open) return undefined;
    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== 'Escape' && e.code !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      buttonRef.current?.focus();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [open]);

  const focusOption = (delta: 1 | -1): void => {
    const items = wrapRef.current?.querySelectorAll<HTMLButtonElement>('.dropdown-opt');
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
    <div ref={wrapRef} className={`dropdown-wrap subject-select-wrap ${block ? 'dropdown-block' : ''}`}>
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

      <AnimatePresence>
        {open && (
          <>
            <div className="ctx-overlay-soft" onClick={() => setOpen(false)} />
            <motion.ul
              role="listbox"
              aria-label={ariaLabel}
              className="dropdown-pop"
              initial={{ opacity: 0, y: -4 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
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
            </motion.ul>
          </>
        )}
      </AnimatePresence>
    </div>
  );
}
