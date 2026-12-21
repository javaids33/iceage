import React from 'react';
import { AlertTriangle, Inbox, Loader2, Lock } from 'lucide-react';
import { ApiError, describeApiError, isAuthError } from '../api/client';

export const LoadingState: React.FC<{ label?: string }> = ({ label = 'Loading…' }) => (
  <div className="state-box" role="status" aria-live="polite">
    <Loader2 size={16} className="spin" />
    <span>{label}</span>
  </div>
);

export const EmptyState: React.FC<{
  title: string;
  detail?: React.ReactNode;
  action?: React.ReactNode;
}> = ({ title, detail, action }) => (
  <div className="state-box">
    <Inbox size={16} />
    <span>{title}</span>
    {detail && <div className="state-detail">{detail}</div>}
    {action && <div style={{ width: '100%' }}>{action}</div>}
  </div>
);

/** Error view that distinguishes RBAC (401/403) from other failures. */
export const ErrorState: React.FC<{
  error: unknown;
  onRetry?: () => void;
  context?: string;
}> = ({ error, onRetry, context }) => {
  const auth = isAuthError(error);
  const status = error instanceof ApiError ? error.status : undefined;
  return (
    <div className={`state-box ${auth ? 'state-auth' : 'state-error'}`} role="alert">
      {auth ? <Lock size={16} /> : <AlertTriangle size={16} />}
      <span>
        {context ? `${context}: ` : ''}
        {auth ? (status === 401 ? 'Authentication required' : 'Permission denied') : 'Request failed'}
      </span>
      <div className="state-detail">{describeApiError(error)}</div>
      {onRetry && (
        <div style={{ width: '100%' }}>
          <button type="button" className="btn btn-sm" onClick={onRetry}>
            Retry
          </button>
        </div>
      )}
    </div>
  );
};

export const ProgressBar: React.FC<{
  pct: number;
  tone?: 'green' | 'blue' | 'yellow';
  label?: string;
}> = ({ pct, tone = 'green', label }) => {
  const clamped = Math.max(0, Math.min(100, Number.isFinite(pct) ? pct : 0));
  return (
    <div title={label ?? `${clamped.toFixed(0)}%`}>
      <div className="progress-track" role="progressbar" aria-valuenow={clamped} aria-valuemin={0} aria-valuemax={100}>
        <div className={`progress-fill tone-${tone}`} style={{ width: `${clamped}%` }} />
      </div>
    </div>
  );
};
