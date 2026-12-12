// Subject text field with a themed suggestion popover.
//
// Free text is always allowed (subjects are user vocabulary — any name
// can be typed, like the desktop combo box); existing subjects are
// offered as you type, matched with the same normalization rules as
// search. Replaces the native <datalist>, whose popup ignores theming.
import { useMemo, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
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

  const suggestions = useMemo<string[]>(() => {
    const q = matchKey(value);
    const list = q
      ? subjects.filter((s) => matchKey(s).includes(q))
      : subjects;
    return list.slice(0, 8);
  }, [value, subjects]);

  return (
    <div className="field subject-field">
      <span className="field-label">{label}</span>
      <div className="dropdown-wrap">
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
            <motion.ul
              className="dropdown-pop"
              initial={{ opacity: 0, y: -4, scale: 0.99 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, y: -4, scale: 0.99 }}
              transition={{ duration: 0.14 }}
            >
              {suggestions.map((s) => (
                <li key={s}>
                  <button
                    type="button"
                    className="dropdown-opt"
                    onMouseDown={(e) => {
                      e.preventDefault();
                      onChange(s);
                      setOpen(false);
                    }}
                  >
                    {s}
                  </button>
                </li>
              ))}
            </motion.ul>
          )}
        </AnimatePresence>
      </div>
    </div>
  );
}
