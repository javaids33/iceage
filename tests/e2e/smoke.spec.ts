import { test, expect } from '@playwright/test';

test.describe('IceAge Web UI Smoke Suite', () => {
  test('renders branding, switches catalogs/buckets, inspects live DAGs & all platform views with zero console errors', async ({
    page,
  }) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];

    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        consoleErrors.push(msg.text());
      }
    });
    page.on('pageerror', (err) => {
      pageErrors.push(err.message);
    });

    await page.goto('/', { waitUntil: 'networkidle' });

    // 1. IceAge SVG branding in header
    const iconImg = page.getByTestId('iceage-icon');
    const logoImg = page.getByTestId('iceage-logo');
    await expect(iconImg).toBeVisible();
    await expect(logoImg).toBeVisible();
    expect(await iconImg.evaluate((el: HTMLImageElement) => el.complete && el.naturalWidth > 0)).toBe(true);
    expect(await logoImg.evaluate((el: HTMLImageElement) => el.complete && el.naturalWidth > 0)).toBe(true);

    // 2. Catalog & cloud-bucket switcher + Code & Tables explorer on site-a
    const tree = page.getByTestId('namespace-tree');
    await expect(tree).toBeVisible();
    await expect(page.getByTestId('tree-asset-story.anomalies')).toBeVisible();
    await expect(page.getByTestId('tree-asset-mart.daily_revenue')).toBeVisible();

    // Verify Check-In modal opens cleanly (without mutating live demo tables)
    await page.getByTestId('tree-asset-story.anomalies').click();
    await page.getByTestId('checkin-open-btn').click();
    await expect(page.getByText('Code & Data Check-In')).toBeVisible();
    await page.getByRole('button', { name: 'Cancel' }).click();

    // 3. Commits tab: inspect story.anomalies and mart.daily_revenue commit DAGs
    await page.getByTestId('tab-commits').click();
    await expect(page.getByTestId('commits-table-select')).toBeVisible();
    await page.getByTestId('commits-table-select').selectOption('story.anomalies');
    await expect(page.getByTestId('commit-dag-svg')).toBeVisible();
    await expect(page.getByTestId('commit-inspector')).toBeVisible();
    await expect(page.getByText('bad_18b1f6').first()).toBeVisible();

    await page.getByTestId('commits-table-select').selectOption('mart.daily_revenue');
    await expect(page.getByTestId('commit-dag-svg')).toBeVisible();
    await expect(page.getByTestId('commit-inspector')).toBeVisible();

    // 4. Switch catalog to site-b (s3://othersite/) and verify iot.anomalies discovery
    const catalogSelect = page.getByTestId('catalog-select');
    await expect(catalogSelect).toBeVisible();
    await catalogSelect.selectOption('site-b');
    await page.getByTestId('tab-code').click();
    await expect(page.getByTestId('tree-asset-iot.anomalies')).toBeVisible();

    // Switch back to site-a
    await catalogSelect.selectOption('site-a');
    await expect(page.getByTestId('tree-asset-story.anomalies')).toBeVisible();

    // 5. Pull Requests & A/B view
    await page.getByTestId('tab-prs').click();
    await expect(page.getByTestId('pr-list')).toBeVisible();

    // 6. Workflows / Actions view
    await page.getByTestId('tab-actions').click();
    await expect(page.getByTestId('workflows-panel')).toBeVisible();
    await expect(page.getByTestId('workflow-runs-list')).toBeVisible();
    await expect(page.getByTestId('workflow-run-detail')).toBeVisible();

    // 7. Data Integrations view
    await page.getByTestId('tab-integrations').click();
    await expect(page.getByTestId('integrations-panel')).toBeVisible();
    await expect(page.getByTestId('add-integration-btn')).toBeVisible();

    // 8. Asset Health dashboard
    await page.getByTestId('tab-health').click();
    await expect(page.getByTestId('asset-health-tab')).toBeVisible();
    await expect(page.getByTestId('evaluate-health-btn')).toBeVisible();

    // 9. Lineage & Migrations tab
    await page.getByTestId('tab-lineage').click();
    await expect(page.getByTestId('lineage-migrations-tab')).toBeVisible();
    await expect(page.getByTestId('lineage-dag-svg')).toBeVisible();
    await expect(page.getByTestId('migrations-panel')).toBeVisible();

    // 10. Plugins view
    await page.getByTestId('tab-plugins').click();
    await expect(page.getByTestId('plugins-tab')).toBeVisible();
    await expect(page.getByTestId('plugin-runner')).toBeVisible();

    // 11. Settings: Guardrails, Hooks, Keys, Git Repos, Storage & Alerts
    await page.getByTestId('tab-settings').click();
    await expect(page.getByTestId('settings-tab')).toBeVisible();
    await expect(page.getByTestId('guardrails-panel')).toBeVisible();

    await page.getByTestId('settings-subtab-hooks').click();
    await expect(page.getByTestId('hooks-panel')).toBeVisible();

    await page.getByTestId('settings-subtab-keys').click();
    await expect(page.getByTestId('keys-panel')).toBeVisible();

    await page.getByTestId('settings-subtab-git').click();
    await expect(page.getByTestId('git-repos-panel')).toBeVisible();

    await page.getByTestId('settings-subtab-storage').click();
    await expect(page.getByTestId('storage-panel')).toBeVisible();

    await page.getByTestId('settings-subtab-alerts').click();
    await expect(page.getByTestId('alerts-webhooks-panel')).toBeVisible();

    expect(pageErrors, `Uncaught page errors: ${pageErrors.join(' | ')}`).toEqual([]);
    expect(consoleErrors, `Console errors: ${consoleErrors.join(' | ')}`).toEqual([]);
  });
});
