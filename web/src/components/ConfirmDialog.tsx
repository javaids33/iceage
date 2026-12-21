import React, { useCallback, useRef, useState } from 'react';

interface ConfirmRequest {
  title: string;
  message: React.ReactNode;
  confirmLabel?: string;
  danger?: boolean;
}

/**
 * In-app confirmation modal (avoids native window.confirm, which blocks the page and
 * browser automation). Usage:
 *   const [confirmEl, confirm] = useConfirm();
 *   if (!(await confirm({ title, message }))) return;
 *   ...render {confirmEl}
 */
export function useConfirm(): [React.ReactNode, (req: ConfirmRequest) => Promise<boolean>] {
  const [req, setReq] = useState<ConfirmRequest | null>(null);
  const resolver = useRef<((ok: boolean) => void) | null>(null);

  const confirm = useCallback((r: ConfirmRequest) => {
    setReq(r);
    return new Promise<boolean>((resolve) => {
      resolver.current = resolve;
    });
  }, []);

  const close = (ok: boolean) => {
    resolver.current?.(ok);
    resolver.current = null;
    setReq(null);
  };

  const el = req ? (
    <div className="modal-backdrop" onClick={() => close(false)} data-testid="confirm-dialog">
      <div
        className="modal-card"
        style={{ maxWidth: 520 }}
        role="dialog"
        aria-modal="true"
        aria-label={req.title}
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === 'Escape') close(false);
        }}
      >
        <div className="modal-header">
          <span>{req.title}</span>
        </div>
        <div className="modal-body text-sm" style={{ lineHeight: 1.6 }}>
          {req.message}
        </div>
        <div className="modal-footer">
          <button type="button" className="btn" onClick={() => close(false)}>
            Cancel
          </button>
          <button
            type="button"
            autoFocus
            className={`btn ${req.danger ? 'btn-danger' : 'btn-primary'}`}
            onClick={() => close(true)}
            data-testid="confirm-dialog-ok"
          >
            {req.confirmLabel ?? 'Confirm'}
          </button>
        </div>
      </div>
    </div>
  ) : null;

  return [el, confirm];
}
