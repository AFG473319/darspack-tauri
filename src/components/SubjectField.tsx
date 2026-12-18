// Subject text field with matching suggestions.
//
// Free text is always allowed (subjects are user vocabulary — any name
// can be typed, like the desktop combo box); existing subjects are
// offered as you type, matched with the same normalization rules as
// search. The suggestion panel expands in flow under the input (never
// an overlay), so scroll containers can never clip it: it pushes the
// fields below it down inside the same scroll area.
import { useId, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
import { useKeyLayer } from '../lib/key-layers';
import { matchKey } from '../lib/normalize';

export default function SubjectField({
  label,
  value,
  onChange,
  subjects,
  placeholder,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  subjects: string[];
  placeholder?: string;
}) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const baseId = useId();
  const labelId = `${baseId}-label`;
  const listboxId = `${baseId}-listbox`;
  const optionId = (index: number): string => `${baseId}-option-${index}`;
  const queryKey = matchKey(value);

  const suggestions = useMemo<string[]>(() => {
    const list = queryKey
      ? subjects.filter((s) => matchKey(s).includes(queryKey))
      : subjects;
    return list.slice(0, 8);
  }, [queryKey, subjects]);

  const show = open && suggestions.length > 0;
  const activeIndex = active >= 0 && active < suggestions.length ? active : -1;

  const pick = (suggestion: string): void => {
    onChange(suggestion);
    setOpen(false);
    setActive(-1);
    inputRef.current?.focus();
  };

  // Escape closes only the visible suggestion panel; the layer stack
  // stops it from also closing the dialog or detail pane behind it.
  useKeyLayer(
    'suggest',
    () => {
      setOpen(false);
      setActive(-1);
    },
    show,
  );

  const onKeyDown = (e: ReactKeyboardEvent<HTMLInputElement>): void => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setOpen(true);
      if (suggestions.length > 0) {
        setActive((prev) => (prev < 0 ? 0 : (prev + 1) % suggestions.length));
      }
      return;
    }
    if (e.key === 'ArrowUp') {
      if (!show) return;
      e.preventDefault();
      setActive((prev) =>
        prev <= 0 ? suggestions.length - 1 : (prev - 1) % suggestions.length,
      );
      return;
    }
    if (e.key === 'Enter' && show && activeIndex >= 0) {
      e.preventDefault();
      pick(suggestions[activeIndex]);
      return;
    }
    if (e.key === 'Tab') {
      setOpen(false);
      setActive(-1);
    }
  };

  return (
    <div className="field subject-field">
      <span className="field-label" id={labelId}>{label}</span>
      <div className="suggest-wrap">
        <input
          ref={inputRef}
          value={value}
          role="combobox"
          aria-expanded={show}
          aria-controls={listboxId}
          aria-autocomplete="list"
          aria-activedescendant={activeIndex >= 0 ? optionId(activeIndex) : undefined}
          aria-labelledby={labelId}
          onChange={(e) => {
            onChange(e.target.value);
            setOpen(true);
            setActive(-1);
          }}
          onFocus={() => {
            setOpen(true);
          }}
          onBlur={() => {
            setOpen(false);
            setActive(-1);
          }}
          onKeyDown={onKeyDown}
          placeholder={placeholder}
          autoComplete="off"
        />
        <AnimatePresence>
          {show && (
            <motion.div
              className="suggest-panel"
              role="listbox"
              id={listboxId}
              aria-labelledby={labelId}
              initial={{ opacity: 0, y: -6 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
              transition={{ duration: 0.15, ease: 'easeOut' }}
            >
              {suggestions.map((s, index) => {
                const exact = matchKey(s) === queryKey && queryKey !== '';
                return (
                  <button
                    key={s}
                    id={optionId(index)}
                    type="button"
                    role="option"
                    tabIndex={-1}
                    aria-selected={index === activeIndex}
                    className={`suggest-item ${exact ? 'exact' : ''} ${
                      index === activeIndex ? 'active' : ''
                    }`}
                    onMouseDown={(e) => e.preventDefault()}
                    onMouseEnter={() => setActive(index)}
                    onClick={() => pick(s)}
                  >
                    <span className="suggest-icon" aria-hidden="true">
                      <Icon name="book-open" size={13} />
                    </span>
                    <span className="suggest-name">{s}</span>
                    <span className="suggest-check" aria-hidden="true">
                      <Icon name="check" size={14} />
                    </span>
                  </button>
                );
              })}
            </motion.div>
          )}
        </AnimatePresence>
      </div>
    </div>
  );
}
