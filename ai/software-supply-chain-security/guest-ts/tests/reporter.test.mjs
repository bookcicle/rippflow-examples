import test from 'node:test';
import assert from 'node:assert/strict';
import { buildSupplyChainBundle } from '../src/reporter.ts';

test('clean scan with complete coverage emits NO_NOTIFICATION_REQUIRED and suppresses non-prod', () => {
  const bundle = buildSupplyChainBundle({
    runId: 'clean-1',
    plan: {
      scheduleSlotId: '2026-12-04T02:00Z',
      affectedRelease: 'release/wasm',
      skippedDuplicateSchedule: false,
      monitoringCoverage: { complete: true, totalCollectors: 8, failedCollectors: [] },
      items: [
        {
          findingId: 'FND-RING',
          cveId: 'CVE-2026-9003',
          packageName: 'ring',
          severity: 'HIGH',
          impactClass: 'NOT_AFFECTED',
          materialChange: true,
        },
        {
          findingId: 'FND-DEV',
          cveId: 'CVE-2026-9004',
          packageName: 'proptest',
          severity: 'MEDIUM',
          impactClass: 'DEVELOPMENT_ONLY',
          materialChange: true,
        },
        {
          findingId: 'FND-EXP',
          cveId: 'CVE-2026-9005',
          packageName: 'kotlin-wasm-gc',
          severity: 'HIGH',
          impactClass: 'EXPERIMENTAL_ONLY',
          materialChange: true,
        },
      ],
    },
    registryFindings: [],
  });

  assert.equal(bundle.overallStatus, 'NO_NOTIFICATION_REQUIRED');
  assert.equal(bundle.notificationTrigger.required, false);
  assert.equal(bundle.criticalAlertDoc, null);
  assert.equal(bundle.report.suppressedFindings.length, 3);
});

test('failed collector feed NEVER reports clean scan and raises MONITORING_FAILURE_ALERT', () => {
  const bundle = buildSupplyChainBundle({
    runId: 'fail-feed-1',
    plan: {
      scheduleSlotId: '2026-12-05T02:00Z',
      affectedRelease: 'release/wasm',
      skippedDuplicateSchedule: false,
      monitoringCoverage: {
        complete: false,
        totalCollectors: 8,
        failedCollectors: ['nvd_cve', 'cisa_kev'],
      },
      items: [],
    },
    registryFindings: [],
  });

  assert.equal(bundle.overallStatus, 'MONITORING_DEGRADED_ALERT');
  assert.equal(bundle.notificationTrigger.required, true);
  assert.equal(bundle.notificationTrigger.notificationKind, 'MONITORING_FAILURE_ALERT');
  assert.match(bundle.markdownReport, /OPERATIONAL ALERT/);
});

test('critical host Wasmtime finding triggers CRITICAL_ESCALATION with 8-point AOT plan', () => {
  const bundle = buildSupplyChainBundle({
    runId: 'crit-1',
    plan: {
      scheduleSlotId: '2026-12-03T02:00Z',
      affectedRelease: 'release/wasm',
      skippedDuplicateSchedule: false,
      monitoringCoverage: { complete: true, totalCollectors: 8, failedCollectors: [] },
      items: [
        {
          findingId: 'FND-WASM',
          cveId: 'CVE-2026-9001',
          packageName: 'wasmtime',
          severity: 'CRITICAL',
          kevListed: true,
          impactClass: 'PRODUCTION_HOST_IMPACT',
          deployedVersion: '49.0.7',
          repoVersion: '49.0.7',
          affectedRange: '< 49.0.8',
          materialChange: true,
          sources: ['github_security_advisories', 'osv'],
          sourceUrls: ['https://github.com/a', 'https://osv.dev/a'],
        },
      ],
    },
    registryFindings: [
      {
        findingId: 'FND-WASM',
        cveId: 'CVE-2026-9001',
        packageName: 'wasmtime',
        affectedRelease: 'release/wasm',
        severity: 'CRITICAL',
        impactClass: 'PRODUCTION_HOST_IMPACT',
        lifecycleState: 'MITIGATION_AVAILABLE',
        remediationState: 'mitigation_only',
        advisoryFingerprint: 'fp1',
        investigatedVersion: 1,
        evidence: {
          securityImpact: 'sandbox_escape',
          analystModel: 'meridian-fast-v1',
          reviewerModel: 'meridian-pro-v2',
          wasmtimeUpdatePlan: {
            applicable: true,
            trustedCompilerUpdate: 'Upgrade Wasmtime',
            executionOnlyAotRunnerRebuild: 'Rebuild aot-only',
            existingPortableComponentInventory: 'List .wasm',
            aotCacheRecompilation: 'Recompile .cwasm',
            signatureAndProvenanceVerification: 'Verify HMAC',
            compatibilityChecks: 'Check WIT',
            isolationAndGovernorRegressionTests: 'Run suites',
            fleetRolloutAndRevocation: 'Rotate epoch',
          },
          review: {
            verificationStatus: 'VERIFIED',
            overrideDeterministicVersionMatch: false,
          },
        },
        history: [],
        updatedAt: '2026-12-03T02:02:00Z',
      },
    ],
  });

  assert.equal(bundle.overallStatus, 'CRITICAL_ESCALATION');
  assert.equal(bundle.notificationTrigger.required, true);
  assert.equal(bundle.notificationTrigger.notificationKind, 'CRITICAL_ESCALATION');
  assert.ok(bundle.criticalAlertDoc !== null);
  assert.match(bundle.markdownReport, /8-Point Wasmtime AOT vs Guest Update Plan/);
});
