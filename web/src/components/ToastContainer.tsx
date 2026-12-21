import React from 'react';
import { X } from 'lucide-react';

export interface ToastMessage {
  id: string;
  tone: 'ok' | 'error' | 'info' | 'warn';
  title: string;
  detail?: string;
}

interface ToastContainerProps {
  toasts: ToastMessage[];
  onDismiss: (id: string) => void;
}

export const ToastContainer: React.FC<ToastContainerProps> = ({ toasts, onDismiss }) => {
  if (toasts.length === 0) return null;

  return (
    <div className="toast-stack" aria-live="polite">
      {toasts.map((t) => (
        <div
          key={t.id}
          className="toast-item"
          style={{
            borderColor:
              t.tone === 'error'
                ? 'var(--accent-red)'
                : t.tone === 'ok'
                  ? 'var(--accent-green)'
                  : t.tone === 'warn'
                    ? 'var(--accent-yellow)'
                    : 'var(--accent-blue)',
          }}
        >
          <div>
            <div style={{ fontWeight: 600 }}>{t.title}</div>
            {t.detail && <div className="text-muted text-sm">{t.detail}</div>}
          </div>
          <button
            type="button"
            className="btn btn-sm"
            style={{ padding: '2px 5px' }}
            onClick={() => onDismiss(t.id)}
          >
            <X size={12} />
          </button>
        </div>
      ))}
    </div>
  );
};
