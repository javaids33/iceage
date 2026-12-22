import React, { useCallback, useRef, useState } from 'react';

/** Extra input rendered inside the dialog; its value is returned by `confirmForm`. */
export type ConfirmField =
  | {
      kind: 'checkbox';
      name: string;
      label: React.ReactNode;
      help?: React.ReactNode;
      defaultValue?: boolean;
    }
  | {
      kind: 'text';
      name: string;
      label: React.ReactNode;
      help?: React.ReactNode;
      placeholder?: string;
      defaultValue?: string;
    };

export type ConfirmValues = Record<string, string | boolean>;

interface ConfirmRequest {
  title: string;
  message: React.ReactNode;
  confirmLabel?: string;
  danger?: boolean;
  fields?: ConfirmField[];
}

function initialValues(fields?: ConfirmField[]): ConfirmValues {
  const v: ConfirmValues = {};
  for (const f of fields ?? []) {
    v[f.name] = f.kind === 'checkbox' ? f.defaultValue ?? false : f.defaultValue ?? '';
  }
  return v;
}

/**
 * In-app confirmation modal (avoids native window.confirm, which blocks the page and
 * browser automation). Usage:
 *   const [confirmEl, confirm, confirmForm] = useConfirm();
 *   if (!(await confirm({ title, message }))) return;
 *   const values = await confirmForm({ title, message, fields }); // null when cancelled
 *   ...render {confirmEl}
 */
export function useConfirm(): [
  React.ReactNode,
  (req: ConfirmRequest) => Promise<boolean>,
  (req: ConfirmRequest) => Promise<ConfirmValues | null>,
] {
  const [req, setReq] = useState<ConfirmRequest | null>(null);
  const [values, setValues] = useState<ConfirmValues>({});
  const resolver = useRef<((v: ConfirmValues | null) => void) | null>(null);

  const confirmForm = useCallback((r: ConfirmRequest) => {
    setReq(r);
    setValues(initialValues(r.fields));
    return new Promise<ConfirmValues | null>((resolve) => {
      resolver.current = resolve;
    });
  }, []);

  const confirm = useCallback(
    (r: ConfirmRequest) => confirmForm(r).then((v) => v !== null),
    [confirmForm]
  );

  const close = (ok: boolean) => {
    resolver.current?.(ok ? values : null);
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
          {req.fields && req.fields.length > 0 && (
            <div className="stack-sm" style={{ marginTop: 12 }}>
              {req.fields.map((f) =>
                f.kind === 'checkbox' ? (
                  <div key={f.name}>
                    <label className="flex-row" style={{ cursor: 'pointer', gap: 6 }}>
                      <input
                        type="checkbox"
                        checked={Boolean(values[f.name])}
                        onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.checked }))}
                        data-testid={`confirm-field-${f.name}`}
                        data-tour={`confirm-field-${f.name}`}
                      />
                      <span>{f.label}</span>
                    </label>
                    {f.help && (
                      <div className="text-muted text-sm" style={{ marginLeft: 22 }}>
                        {f.help}
                      </div>
                    )}
                  </div>
                ) : (
                  <div key={f.name}>
                    <label className="form-label">{f.label}</label>
                    <input
                      className="input"
                      placeholder={f.placeholder}
                      value={String(values[f.name] ?? '')}
                      onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault();
                          close(true);
                        }
                      }}
                      data-testid={`confirm-field-${f.name}`}
                      data-tour={`confirm-field-${f.name}`}
                    />
                    {f.help && <div className="text-muted text-sm">{f.help}</div>}
                  </div>
                )
              )}
            </div>
          )}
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
            data-tour="confirm-ok"
          >
            {req.confirmLabel ?? 'Confirm'}
          </button>
        </div>
      </div>
    </div>
  ) : null;

  return [el, confirm, confirmForm];
}
