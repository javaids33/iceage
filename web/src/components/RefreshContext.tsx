import { createContext, useContext } from 'react';

/**
 * Shared "data may be stale" signal. App bumps `refreshKey` after it re-fetches
 * (tab switch, window focus, any successful mutation). Views that load their own
 * data add `refreshKey` to their effect deps so they re-fetch too.
 */
export interface RefreshContextValue {
  refreshKey: number;
  requestRefresh: () => void;
}

export const RefreshContext = createContext<RefreshContextValue>({
  refreshKey: 0,
  requestRefresh: () => undefined,
});

export function useRefreshKey(): number {
  return useContext(RefreshContext).refreshKey;
}

export function useRequestRefresh(): () => void {
  return useContext(RefreshContext).requestRefresh;
}
