// Subject text field with matching suggestions.
//
// Free text is always allowed (subjects are user vocabulary — any name
// can be typed, like the desktop combo box); existing subjects are
// offered as you type, matched with the same normalization rules as
// search. The suggestion panel expands in flow under the input (never
// an overlay), so scroll containers can never clip it: it pushes the
// fields below it down inside the same scroll area.
import { useMemo, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import Icon from './Icon';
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
  const queryKey = matchKey(value);

  const suggestions = useMemo<string[]>(() => {
    const list = queryKey
      ? subjects.filter((s) => matchKey(s).includes(queryKey))
      : subjects;
    return list.slice(0, 8);
  }, [queryKey, subjects]);

  return (
    <div className="field subject-field">
      <span className="field-label">{label}</span>
      <div className="suggest-wrap">
        <input
          value={value}
          onChange={(e) => {
            onChange(e.target.value);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          onBlur={() => window.setTimeout(() => setOpen(false), 140)}
          placeholder={placeholder}
          autoComplete="off"
        />
        <AnimatePresence>
          {open && suggestions.length > 0 && (
            <motion.div
              className="suggest-panel"
              initial={{ opacity: 0, y: -6 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
              transition={{ duration: 0.15, ease: 'easeOut' }}
            >
              {suggestions.map((s) => {
                const exact = matchKey(s) === queryKey && queryKey !== '';
                return (
                  <button
                    key={s}
                    type="button"
                    className={`suggest-item ${exact ? 'exact' : ''}`}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      onChange(s);
                      setOpen(false);
                    }}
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
