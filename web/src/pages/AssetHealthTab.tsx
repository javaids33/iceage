import React, { useMemo, useState } from 'react';
import { AlertTriangle, HeartPulse, RefreshCw, ShieldAlert } from 'lucide-react';
import { api } from '../api/client';
import type { AssetHealthItem, AssetHealthSummary } from '../api/types';
import { errorMessage, formatTimestamp, scoreColorClass, plural } from '../utils/format';

interface AssetHealthTabProps {
  catalogId: string;
  healthSummary: AssetHealthSummary | null;
  onRefresh: (evaluated?: AssetHealthSummary) => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

export const AssetHealthTab: React.FC<AssetHealthTabProps> = ({
  catalogId,
  healthSummary,
  onRefresh,
  notify,
}) => {
  const [evaluating, setEvaluating] = useState(false);
  const [selectedAsset, setSelectedAsset] = useState<AssetHealthItem | null>(null);
  const [filterKind, setFilterKind] = useState<string>('ALL');

  async function handleEvaluate() {
    setEvaluating(true);
    try {
      const updated = await api.evaluateAssetHealth(catalogId);
      await onRefresh(updated);
      if (updated.overall_score === null || updated.status === 'unreachable') {
        const detail = updated.unreachable_catalogs?.map((c) => `${c.catalog_id}: ${c.error}`).join('; ');
        notify('error', 'Catalog unreachable', detail || 'Health could not be evaluated');
      } else if ((updated.errored_count ?? 0) > 0) {
        notify(
          'warn',
          'Asset Health Evaluated with errors',
          `${updated.errored_count} asset(s) could not be evaluated; score covers ${updated.total_assets} assets`
        );
      } else {
        notify(
          'ok',
          'Asset Health Evaluated',
          `Overall score: ${updated.overall_score}/100 across ${updated.total_assets} assets`
        );
      }
    } catch (err) {
      notify('error', 'Evaluation failed', errorMessage(err));
    } finally {
      setEvaluating(false);
    }
  }

  const assets = useMemo(() => {
    const list = healthSummary?.assets ?? [];
    if (filterKind === 'ALL') return list;
    return list.filter((a) => a.asset_kind === filterKind);
  }, [healthSummary, filterKind]);

  return (
    <div className="stack-md" data-testid="asset-health-tab">
      {healthSummary && (healthSummary.errored_count ?? 0) > 0 && (
        <div className="pill pill-red" data-testid="asset-health-errors">
          error: {healthSummary.errored_count} asset(s) could not be evaluated (
          {healthSummary.errors?.map((e) => e.asset_fqn).join(', ')})
        </div>
      )}
      {/* Top Scorecard */}
      <div className="grid-4">
        <div className="stat-card">
          <div className="stat-label">Overall Platform Health</div>
          <div className="stat-value">
            {healthSummary && healthSummary.overall_score === null ? (
              <span className="pill pill-red" style={{ fontSize: 18, padding: '4px 12px' }}>
                unreachable
              </span>
            ) : healthSummary && healthSummary.overall_score !== null ? (
              <span className={`pill pill-${scoreColorClass(healthSummary.overall_score)}`} style={{ fontSize: 18, padding: '4px 12px' }}>
                {healthSummary.overall_score} / 100
              </span>
            ) : (
              '—'
            )}
          </div>
        </div>
        <div className="stat-card">
          <div className="stat-label">Healthy (score ≥ 70)</div>
          <div className="stat-value" style={{ color: 'var(--accent-green)' }}>
            {healthSummary?.healthy_count ?? 0}
          </div>
        </div>
        <div className="stat-card">
          <div className="stat-label">Warning (40–69)</div>
          <div className="stat-value" style={{ color: 'var(--accent-yellow)' }}>
            {healthSummary?.warning_count ?? 0}
          </div>
        </div>
        <div className="stat-card">
          <div className="stat-label">Critical (&lt; 40)</div>
          <div className="stat-value" style={{ color: 'var(--accent-red)' }}>
            {healthSummary?.critical_count ?? 0}
          </div>
        </div>
      </div>

      {/* Per-asset table */}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <HeartPulse size={16} />
            <span>
              Asset Health Scorecard (
              {filterKind === 'ALL'
                ? (healthSummary?.total_assets ?? assets.length)
                : `${assets.length} of ${healthSummary?.total_assets ?? 0}`}
              )
            </span>
          </div>
          <div className="flex-row">
            <select
              className="select"
              style={{ width: 150 }}
              value={filterKind}
              onChange={(e) => setFilterKind(e.target.value)}
            >
              <option value="ALL">All Asset Kinds</option>
              <option value="mv">Materialized Views</option>
              <option value="table">Tables</option>
              <option value="view">Views</option>
              <option value="integration">Integrations</option>
            </select>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              data-testid="evaluate-health-btn"
              disabled={evaluating}
              onClick={() => void handleEvaluate()}
            >
              <RefreshCw size={12} className={evaluating ? 'spin' : ''} />
              {evaluating ? 'Evaluating...' : 'Evaluate Now'}
            </button>
          </div>
        </div>

        <div className="data-table-wrap">
          {assets.length === 0 ? (
            <div className="empty-state">
              No asset health snapshots yet. Click <strong>Evaluate Now</strong> to score freshness,
              quality anomalies, contract drift, and stale branches.
            </div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>Asset</th>
                  <th>Kind</th>
                  <th>Score</th>
                  <th>Freshness (30%)</th>
                  <th>Quality (30%)</th>
                  <th>Contract (25%)</th>
                  <th>Maint. (15%)</th>
                  <th>Flags</th>
                </tr>
              </thead>
              <tbody>
                {assets.map((a) => {
                  const tone = scoreColorClass(a.score);
                  return (
                    <tr
                      key={`${a.catalog_id}.${a.asset_fqn}`}
                      onClick={() => setSelectedAsset(a)}
                      style={{
                        cursor: 'pointer',
                        background:
                          selectedAsset?.asset_fqn === a.asset_fqn
                            ? 'var(--accent-blue-bg)'
                            : undefined,
                      }}
                    >
                      <td className="mono" style={{ fontWeight: 600 }}>
                        {a.catalog_id}.{a.asset_fqn}
                      </td>
                      <td>
                        <span className="pill pill-muted">{a.asset_kind.toUpperCase()}</span>
                      </td>
                      <td>
                        <span className={`pill pill-${tone}`}>{a.score}/100</span>
                      </td>
                      <td className="mono">{a.freshness_score}</td>
                      <td className="mono">{a.quality_score}</td>
                      <td className="mono">{a.contract_score}</td>
                      <td className="mono">{a.maintenance_score}</td>
                      <td>
                        <div className="flex-row" style={{ gap: 4 }}>
                          {a.stale_branches_count > 0 && (
                            <span className="pill pill-yellow">
                              {a.stale_branches_count} stale branch
                            </span>
                          )}
                          {a.unsigned_writes_count > 0 && (
                            <span className="pill pill-red">
                              {a.unsigned_writes_count} unsigned
                            </span>
                          )}
                          {a.issues.length > 0 && (
                            <span className="pill pill-muted">{plural(a.issues.length, 'issue')}</span>
                          )}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </div>

      {/* Issue Drilldown */}
      {selectedAsset && (
        <div className="panel" data-testid="health-drilldown">
          <div className="panel-header">
            <span>
              Health Drill-Down ·{' '}
              <span className="mono">
                {selectedAsset.catalog_id}.{selectedAsset.asset_fqn}
              </span>
            </span>
            <span className="text-muted text-sm">
              Checked: {formatTimestamp(selectedAsset.checked_at)}
            </span>
          </div>
          <div className="panel-body">
            {selectedAsset.issues.length === 0 ? (
              <div className="banner banner-ok">
                All freshness, quality, contract, and maintenance checks passed cleanly.
              </div>
            ) : (
              <div className="stack-sm">
                {selectedAsset.issues.map((issue, idx) => {
                  const isStr = typeof issue === 'string';
                  const sev = isStr ? 'warning' : issue.severity;
                  const cat = isStr ? 'health' : issue.category;
                  const msg = isStr ? issue : issue.message;
                  return (
                    <div
                      key={idx}
                      className={`banner ${sev === 'critical' ? 'banner-error' : 'banner-warn'}`}
                    >
                      <div className="flex-row">
                        {sev === 'critical' ? (
                          <ShieldAlert size={15} />
                        ) : (
                          <AlertTriangle size={15} />
                        )}
                        <strong>[{cat}]</strong>
                        <span>{msg}</span>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
