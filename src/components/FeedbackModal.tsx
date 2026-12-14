// Feedback form (بازخورد): star rating, topic, message, optional contact.
// The draft auto-saves to disk; submitting saves locally first, then
// posts if an endpoint is configured — a network failure loses nothing.
import { useEffect, useState } from 'react';
import { motion } from 'motion/react';
import Icon from './Icon';
import SubjectSelect from './SubjectSelect';
import * as api from '../lib/api';
import type { Strings } from '../i18n';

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
  const [ready, setReady] = useState(false);

  useEffect(() => {
    let cancelled = false;
    api.getFeedbackDraft().then((draft) => {
      if (cancelled) return;
      const str = (key: string): string => typeof draft[key] === 'string' ? draft[key] as string : '';
      setRating(typeof draft.rating === 'number' ? draft.rating : 0);
      setCategory(str('category') || t.feedbackCategories[0]);
      setMessage(str('message'));
      setContact(str('contact'));
      setReady(true);
    }).catch(() => setReady(true));
    return () => { cancelled = true; };
  }, [t.feedbackCategories]);

  useEffect(() => {
    if (!ready) return;
    const timer = window.setTimeout(() => {
      void api.saveFeedbackDraft({ rating, category, message, contact });
    }, 500);
    return () => window.clearTimeout(timer);
  }, [rating, category, message, contact, ready]);

  const submit = async (): Promise<void> => {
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
      await api.clearFeedbackDraft();
      onDone(result.message);
      onClose();
    } catch {
      setSaving(false);
    }
  };

  return (
    <motion.div
      className="modal-backdrop"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-label={t.feedbackTitle}
    >
      <motion.div
        className="modal-panel"
        style={{ width: 'min(32rem, 94vw)' }}
        initial={{ opacity: 0, y: 24, scale: 0.97 }}
        animate={{ opacity: 1, y: 0, scale: 1 }}
        exit={{ opacity: 0, y: 12, scale: 0.98 }}
        transition={{ type: 'spring', stiffness: 320, damping: 30 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <h2 className="modal-title">{t.feedbackTitle}</h2>
        </div>
        <div className="modal-body">
          <div className="bulk-fields">
            <div className="bulk-field">
              <span className="field-label">{t.feedbackRating}</span>
              <div className="rating-row">
                {[1, 2, 3, 4, 5].map((n) => (
                  <motion.button
                    key={n}
                    type="button"
                    className={`star-btn ${n <= rating ? 'on' : ''}`}
                    onClick={() => setRating(n)}
                    whileTap={{ scale: 0.85 }}
                    aria-label={`${n}`}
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
                onChange={setCategory}
                ariaLabel={t.feedbackCategory}
              />
            </div>
            <label className="field">
              <span className="field-label">{t.feedbackMessage}</span>
              <textarea value={message} onChange={(e) => setMessage(e.target.value)} rows={4} />
            </label>
            <label className="field">
              <span className="field-label">{t.feedbackContact}</span>
              <input value={contact} onChange={(e) => setContact(e.target.value)} dir="auto" />
            </label>
          </div>
        </div>
        <div className="modal-foot">
          <button type="button" className="btn btn-ghost" onClick={onClose}>{t.later}</button>
          <motion.button
            type="button"
            className="btn btn-primary"
            disabled={saving || !message.trim()}
            onClick={() => void submit()}
            whileTap={{ scale: 0.97 }}
          >
            <Icon name="message-square" size={16} />
            {saving ? t.saving : t.feedbackSend}
          </motion.button>
        </div>
      </motion.div>
    </motion.div>
  );
}
