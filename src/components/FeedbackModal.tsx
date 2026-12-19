// Feedback form (بازخورد): star rating, topic, message, optional contact.
// The draft auto-saves to disk; submitting saves locally first, then
// posts if an endpoint is configured — a network failure loses nothing.
import { useCallback, useEffect, useRef, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import { Modal } from './ui';
import SubjectSelect from './SubjectSelect';
import * as api from '../lib/api';
import type { Strings } from '../i18n';

type DraftValues = {
  rating: number;
  category: string;
  message: string;
  contact: string;
};

export default function FeedbackModal({
  t,
  version,
  onClose,
  onDone,
}: {
  t: Strings;
  version: string;
  onClose: () => void;
  onDone: (message: string) => void;
}) {
  const [rating, setRating] = useState(0);
  const [category, setCategory] = useState(t.feedbackCategories[0]);
  const [message, setMessage] = useState('');
  const [contact, setContact] = useState('');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');

  // Latest field values plus save bookkeeping. The refs let a close or
  // unmount flush the current draft immediately instead of waiting for
  // the debounce timer, which would lose the last edit.
  const formRef = useRef<DraftValues>({
    rating: 0,
    category: t.feedbackCategories[0],
    message: '',
    contact: '',
  });
  const touchedRef = useRef<Record<keyof DraftValues, boolean>>({
    rating: false,
    category: false,
    message: false,
    contact: false,
  });
  const readyRef = useRef(false);
  const dirtyRef = useRef(false);
  const submittedRef = useRef(false);
  const timerRef = useRef<number | null>(null);

  const cancelTimer = useCallback((): void => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const flushDraft = useCallback((): void => {
    cancelTimer();
    if (!readyRef.current || !dirtyRef.current || submittedRef.current) return;
    dirtyRef.current = false;
    void api.saveFeedbackDraft({ ...formRef.current });
  }, [cancelTimer]);

  const scheduleSave = useCallback((): void => {
    cancelTimer();
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null;
      flushDraft();
    }, 500);
  }, [cancelTimer, flushDraft]);

  const markDirty = (field: keyof DraftValues): void => {
    touchedRef.current[field] = true;
    dirtyRef.current = true;
    scheduleSave();
  };

  const editRating = (value: number): void => {
    setRating(value);
    formRef.current.rating = value;
    markDirty('rating');
  };

  const editCategory = (value: string): void => {
    setCategory(value);
    formRef.current.category = value;
    markDirty('category');
  };

  const editMessage = (value: string): void => {
    setMessage(value);
    formRef.current.message = value;
    markDirty('message');
  };

  const editContact = (value: string): void => {
    setContact(value);
    formRef.current.contact = value;
    markDirty('contact');
  };

  useEffect(() => {
    let cancelled = false;
    api.getFeedbackDraft().then((draft) => {
      if (cancelled) return;
      const str = (key: string): string => typeof draft[key] === 'string' ? draft[key] as string : '';
      const loadedRating = typeof draft.rating === 'number' ? draft.rating : 0;
      const loadedCategory = str('category') || t.feedbackCategories[0];
      const loadedMessage = str('message');
      const loadedContact = str('contact');
      // A field edited before the load finished keeps the edited value;
      // only untouched fields take the saved draft, so typing early in
      // the form is never overwritten.
      if (!touchedRef.current.rating) {
        setRating(loadedRating);
        formRef.current.rating = loadedRating;
      }
      if (!touchedRef.current.category) {
        setCategory(loadedCategory);
        formRef.current.category = loadedCategory;
      }
      if (!touchedRef.current.message) {
        setMessage(loadedMessage);
        formRef.current.message = loadedMessage;
      }
      if (!touchedRef.current.contact) {
        setContact(loadedContact);
        formRef.current.contact = loadedContact;
      }
      readyRef.current = true;
      if (dirtyRef.current) scheduleSave();
    }).catch(() => {
      if (cancelled) return;
      readyRef.current = true;
      if (dirtyRef.current) scheduleSave();
    });
    return () => { cancelled = true; };
  }, [scheduleSave, t.feedbackCategories]);

  // Flush a pending edit on unmount; the debounce timer alone would
  // lose edits made in the last 500 ms before closing.
  useEffect(() => () => flushDraft(), [flushDraft]);

  const closeModal = (): void => {
    // The draft is flushed on close, so only an in-flight submit blocks it.
    if (saving) return;
    flushDraft();
    onClose();
  };

  const submit = async (): Promise<void> => {
    setError('');
    setSaving(true);
    try {
      const result = await api.submitFeedback({
        app: 'DarsPack',
        version,
        rating: rating || null,
        category,
        message,
        contact,
        sentAt: new Date().toISOString().slice(0, 19),
      });
      // Mark the feedback submitted before clearing the draft, so a
      // pending draft flush can never recreate it; a failed clear
      // changes nothing about the submitted feedback.
      submittedRef.current = true;
      dirtyRef.current = false;
      cancelTimer();
      try {
        await api.clearFeedbackDraft();
      } catch {
        // The submitted feedback stands; a leftover draft is cleared
        // by the next successful submit.
      }
      onDone(result.message);
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setSaving(false);
      if (dirtyRef.current) scheduleSave();
    }
  };

  return (
    <Modal
      label={t.feedbackTitle}
      onClose={closeModal}
      saving={saving}
      style={{ width: 'min(32rem, 94vw)' }}
    >
        <div className="modal-head">
          <h2 className="modal-title">{t.feedbackTitle}</h2>
        </div>
        <div className="modal-body">
          {error && (
            <div className="flag-box flag-box-conflict" style={{ marginTop: 0, marginBottom: '1rem' }} role="alert">
              <div className="flag-box-title">
                <Icon name="triangle-alert" size={15} />
                {t.saveFailedTitle}
              </div>
              <p>{error}</p>
            </div>
          )}
          <fieldset disabled={saving}>
          <div className="bulk-fields">
            <div className="bulk-field">
              <span className="field-label">{t.feedbackRating}</span>
              <div className="rating-row">
                {[1, 2, 3, 4, 5].map((n) => (
                  <motion.button
                    key={n}
                    type="button"
                    className={`star-btn ${n <= rating ? 'on' : ''}`}
                    onClick={() => editRating(n)}
                    aria-label={`${t.feedbackRating}: ${n} / 5`}
                    aria-pressed={rating === n}
                  >
                    <Icon name="star" size={24} />
                  </motion.button>
                ))}
              </div>
            </div>
            <div className="field">
              <span className="field-label">{t.feedbackCategory}</span>
              <SubjectSelect
                block
                options={t.feedbackCategories.map((c) => ({ value: c, label: c }))}
                value={category}
                onChange={editCategory}
                ariaLabel={t.feedbackCategory}
              />
            </div>
            <label className="field">
              <span className="field-label">{t.feedbackMessage}</span>
              <textarea value={message} onChange={(e) => editMessage(e.target.value)} rows={4} />
            </label>
            <label className="field">
              <span className="field-label">{t.feedbackContact}</span>
              <input value={contact} onChange={(e) => editContact(e.target.value)} dir="auto" />
            </label>
          </div>
          </fieldset>
        </div>
        <div className="modal-foot">
          <button type="button" className="btn btn-ghost" onClick={closeModal} disabled={saving}>{t.later}</button>
          <motion.button
            type="button"
            className="btn btn-primary"
            disabled={saving || !message.trim()}
            onClick={() => void submit()}
          >
            <Icon name="message-square" size={16} />
            {saving ? t.saving : t.feedbackSend}
          </motion.button>
        </div>
    </Modal>
  );
}
