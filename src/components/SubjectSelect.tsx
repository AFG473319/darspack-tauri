// Themed dropdown select (replaces the native <select>, whose popup
// cannot be styled). Button shows an optional field prefix and the
// current choice; the popover lists options with a check on the active
// one and closes on outside click. `block` stretches the button to the
// container width, for use as a form field.
import { useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';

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
  const selected = options.find((o) => o.value === value) ?? options[0];

  return (
    <div className={`dropdown-wrap subject-select-wrap ${block ? 'dropdown-block' : ''}`}>
      <button
        type="button"
        className="dropdown-btn"
        onClick={() => setOpen((o) => !o)}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
      >
        <span className="dropdown-label">
          {prefix && <span className="dropdown-prefix">{prefix}</span>}
          <span className="dropdown-value">{selected?.label}</span>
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
                    onClick={() => {
                      onChange(opt.value);
                      setOpen(false);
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
