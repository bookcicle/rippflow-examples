export interface MonitoringCollectorStatus {
  source: string;
  status: string;
  recordCount?: number;
  error?: string | null;
}

export interface MonitoringCoverage {
  complete: boolean;
  totalCollectors?: number;
  succeededCollectors?: number;
  failedCollectors?: string[];
  collectors?: MonitoringCollectorStatus[];
}

export interface PlanFindingItem {
  findingId: string;
  cveId: string;
  packageName: string;
  severity: string;
  kevListed?: boolean;
  affectedRange?: string;
  fixedVersion?: string | null;
  sources?: string[];
  sourceUrls?: string[];
  title?: string;
  sanitizedDescription?: string;
  promptInjectionDetected?: boolean;
  promptInjectionPatterns?: string[];
  repoVersion?: string | null;
  deployedVersion?: string | null;
  deploymentStatus?: string;
  runtimeSurface?: string;
  deployedVersionMatch?: boolean | null;
  repoVersionMatch?: boolean | null;
  deterministicMatchReason?: string;
  impactClass: string;
  advisoryFingerprint?: string;
  isNew?: boolean;
  fingerprintChanged?: boolean;
  patchNewlyAvailable?: boolean;
  kevChanged?: boolean;
  materialChange?: boolean;
  materialChangeReason?: string;
  requiresLlmInvestigation?: boolean;
  deferredByNightlyCap?: boolean;
}

export interface RegistryFindingRecord {
  findingId: string;
  cveId: string;
  packageName: string;
  affectedRelease: string;
  severity: string;
  impactClass: string;
  lifecycleState: string;
  remediationState: string;
  advisoryFingerprint: string;
  investigatedVersion: number;
  evidence: Record<string, unknown>;
  history: unknown[];
  updatedAt: string;
}

export interface EnrichedFinding {
  findingId: string;
  cveId: string;
  packageName: string;
  severity: string;
  kevListed: boolean;
  impactClass: string;
  lifecycleState: string;
  remediationState: string;
  deployedVersion: string | null;
  repoVersion: string | null;
  affectedRange: string;
  fixedVersion: string | null;
  sources: string[];
  sourceUrls: string[];
  materialChange: boolean;
  materialChangeReason: string;
  patchNewlyAvailable: boolean;
  promptInjectionDetected: boolean;
  promptInjectionPatterns: string[];
  securityImpact: string;
  verificationStatus: string;
  budgetExhausted: boolean;
  timeoutUnknownOutcome: boolean;
  fallbackUsed: boolean;
  analystModel: string | null;
  reviewerModel: string | null;
  investigatedVersion: number;
  deterministicMatchReason: string;
  wasmtimeUpdatePlan: Record<string, unknown> | null;
  review: Record<string, unknown>;
}

export interface SuppressedEntry {
  findingId: string;
  cveId: string;
  packageName: string;
  impactClass: string;
  reason: string;
}

export interface NotificationTrigger {
  required: boolean;
  notificationKind: string;
  findingId: string;
  affectedRelease: string;
  severity: string;
  remediationState: string;
  subject: string;
  reason: string;
}

export interface SupplyChainBundle {
  overallStatus: string;
  notificationTrigger: NotificationTrigger;
  report: Record<string, unknown>;
  markdownReport: string;
  criticalAlertDoc: Record<string, unknown> | null;
  weeklyTrendDoc: Record<string, unknown>;
}

const PRODUCTION_CLASSES = new Set([
  'PRODUCTION_HOST_IMPACT',
  'PRODUCTION_GUEST_IMPACT',
  'PRODUCTION_SUPPLY_CHAIN_IMPACT',
  'IMPACT_UNKNOWN',
]);

const CRITICAL_HOST_IMPACTS = new Set([
  'sandbox_escape',
  'cross_tenant_exposure',
  'credential_broker_compromise',
  'host_compromise',
]);

export function extractConfigString(
  payload: Record<string, unknown>,
  options: Record<string, unknown>,
  key: string,
): string | undefined {
  const fromPayload = payload[key];
  if (typeof fromPayload === 'string' && fromPayload.trim().length > 0) {
    return fromPayload.trim();
  }
  const fromOptions = options[key];
  if (typeof fromOptions === 'string' && fromOptions.trim().length > 0) {
    return fromOptions.trim();
  }
  const shards = payload.shards;
  if (Array.isArray(shards)) {
    for (const item of shards) {
      if (item && typeof item === 'object') {
        const v = (item as Record<string, unknown>)[key];
        if (typeof v === 'string' && v.trim().length > 0) {
          return v.trim();
        }
      }
    }
  }
  const byShard = payload.byShard;
  if (byShard && typeof byShard === 'object') {
    for (const item of Object.values(byShard as Record<string, unknown>)) {
      if (item && typeof item === 'object') {
        const v = (item as Record<string, unknown>)[key];
        if (typeof v === 'string' && v.trim().length > 0) {
          return v.trim();
        }
      }
    }
  }
  return undefined;
}

export function buildSupplyChainBundle(input: {
  runId: string;
  plan: Record<string, unknown>;
  registryFindings: RegistryFindingRecord[];
}): SupplyChainBundle {
  const { runId, plan, registryFindings } = input;
  const scheduleSlotId = String(plan.scheduleSlotId ?? '2026-12-03T02:00Z');
  const affectedRelease = String(plan.affectedRelease ?? 'release/wasm-rf-wasm-03-w14-20261202');
  const skippedDup = Boolean(plan.skippedDuplicateSchedule);
  const coverage = (plan.monitoringCoverage ?? {
    complete: false,
    failedCollectors: ['missing_coverage'],
    collectors: [],
  }) as MonitoringCoverage;
  const coverageComplete = Boolean(coverage.complete);
  const failedCollectors = Array.isArray(coverage.failedCollectors)
    ? coverage.failedCollectors.map(String)
    : [];

  const regById = new Map<string, RegistryFindingRecord>();
  for (const r of registryFindings) {
    regById.set(r.findingId, r);
  }

  const planItems = Array.isArray(plan.items) ? (plan.items as PlanFindingItem[]) : [];

  const enriched: EnrichedFinding[] = [];
  const criticalEscalations: EnrichedFinding[] = [];
  const actionableFindings: EnrichedFinding[] = [];
  const suppressedFindings: SuppressedEntry[] = [];

  for (const item of planItems) {
    const reg = regById.get(item.findingId);
    const ev = (reg?.evidence ?? {}) as Record<string, unknown>;
    const rawReview = (ev.review ?? {
      verificationStatus: item.requiresLlmInvestigation ? 'UNVERIFIED' : 'DETERMINISTIC_ONLY',
      overrideDeterministicVersionMatch: false,
    }) as Record<string, unknown>;
    const safeReview: Record<string, unknown> = {
      ...rawReview,
      overrideDeterministicVersionMatch: false,
    };

    const securityImpact = String(ev.securityImpact ?? 'unaffected');
    const verificationStatus = String(safeReview.verificationStatus ?? 'DETERMINISTIC_ONLY');
    const lifecycleState = reg?.lifecycleState ?? (PRODUCTION_CLASSES.has(item.impactClass) ? 'INVESTIGATING' : 'NOT_AFFECTED');
    const remediationState = reg?.remediationState ?? 'none';
    const budgetExhausted = Boolean(ev.budgetExhausted);
    const timeoutUnknownOutcome = Boolean(ev.timeoutUnknownOutcome);
    const fallbackUsed = Boolean(ev.fallbackUsed);
    const patchNewlyAvailable = Boolean(item.patchNewlyAvailable || ev.patchNewlyAvailable);
    const materialChange = Boolean(item.materialChange);
    const materialChangeReason = String(item.materialChangeReason ?? 'scan_update');

    const ef: EnrichedFinding = {
      findingId: item.findingId,
      cveId: item.cveId,
      packageName: item.packageName,
      severity: String(item.severity ?? 'MEDIUM'),
      kevListed: Boolean(item.kevListed),
      impactClass: item.impactClass,
      lifecycleState,
      remediationState,
      deployedVersion: item.deployedVersion ?? null,
      repoVersion: item.repoVersion ?? null,
      affectedRange: String(item.affectedRange ?? 'unknown'),
      fixedVersion: item.fixedVersion ?? null,
      sources: Array.isArray(item.sources) ? item.sources : [],
      sourceUrls: Array.isArray(item.sourceUrls) ? item.sourceUrls : [],
      materialChange,
      materialChangeReason,
      patchNewlyAvailable,
      promptInjectionDetected: Boolean(item.promptInjectionDetected),
      promptInjectionPatterns: Array.isArray(item.promptInjectionPatterns)
        ? item.promptInjectionPatterns
        : [],
      securityImpact,
      verificationStatus,
      budgetExhausted,
      timeoutUnknownOutcome,
      fallbackUsed,
      analystModel: typeof ev.analystModel === 'string' ? ev.analystModel : null,
      reviewerModel: typeof ev.reviewerModel === 'string' ? ev.reviewerModel : null,
      investigatedVersion: reg?.investigatedVersion ?? 0,
      deterministicMatchReason: String(item.deterministicMatchReason ?? ''),
      wasmtimeUpdatePlan:
        ev.wasmtimeUpdatePlan && typeof ev.wasmtimeUpdatePlan === 'object'
          ? (ev.wasmtimeUpdatePlan as Record<string, unknown>)
          : null,
      review: safeReview,
    };
    enriched.push(ef);

    if (!PRODUCTION_CLASSES.has(ef.impactClass)) {
      suppressedFindings.push({
        findingId: ef.findingId,
        cveId: ef.cveId,
        packageName: ef.packageName,
        impactClass: ef.impactClass,
        reason: `Suppressed non-production classification (${ef.impactClass})`,
      });
      continue;
    }

    if (!ef.materialChange && !ef.patchNewlyAvailable && !ef.budgetExhausted && !ef.timeoutUnknownOutcome) {
      suppressedFindings.push({
        findingId: ef.findingId,
        cveId: ef.cveId,
        packageName: ef.packageName,
        impactClass: ef.impactClass,
        reason: 'Suppressed unchanged already-investigated finding',
      });
      continue;
    }

    actionableFindings.push(ef);

    const isHostOrSupplyChain =
      ef.impactClass === 'PRODUCTION_HOST_IMPACT' ||
      ef.impactClass === 'PRODUCTION_SUPPLY_CHAIN_IMPACT';
    const isCriticalCondition =
      ef.severity === 'CRITICAL' ||
      ef.kevListed ||
      CRITICAL_HOST_IMPACTS.has(ef.securityImpact);
    if (isHostOrSupplyChain && isCriticalCondition) {
      criticalEscalations.push(ef);
    }
  }

  let overallStatus = 'NO_NOTIFICATION_REQUIRED';
  let trigger: NotificationTrigger = {
    required: false,
    notificationKind: 'NONE',
    findingId: 'NONE',
    affectedRelease,
    severity: 'INFO',
    remediationState: 'none',
    subject: `[Rippflow Security] No notification required (${scheduleSlotId})`,
    reason: 'Clean scan with complete monitoring coverage and zero actionable production changes.',
  };

  if (skippedDup) {
    overallStatus = 'DUPLICATE_SCHEDULE_SKIPPED';
    trigger = {
      required: false,
      notificationKind: 'NONE',
      findingId: 'DUPLICATE_SCHEDULE',
      affectedRelease,
      severity: 'INFO',
      remediationState: 'skipped',
      subject: `[Rippflow Security] Duplicate schedule slot skipped (${scheduleSlotId})`,
      reason: String(plan.skipReason ?? 'DUPLICATE_SCHEDULE_SLOT_ALREADY_COMPLETED'),
    };
  } else if (!coverageComplete) {
    // HARD INVARIANT: NEVER mark scan clean when any required security feed failed!
    overallStatus = 'MONITORING_DEGRADED_ALERT';
    trigger = {
      required: true,
      notificationKind: 'MONITORING_FAILURE_ALERT',
      findingId: `MONITORING_FAILURE:${scheduleSlotId}`,
      affectedRelease,
      severity: 'HIGH',
      remediationState: `collectors_failed:${failedCollectors.join(',') || 'unknown'}`,
      subject: `[Rippflow Security][OPERATIONAL ALERT] Monitoring coverage incomplete (${failedCollectors.join(', ')})`,
      reason: `Security feed collection failed for: ${failedCollectors.join(', ')}. Scan CANNOT be marked clean.`,
    };
  } else if (criticalEscalations.length > 0) {
    const top = criticalEscalations[0];
    overallStatus = 'CRITICAL_ESCALATION';
    trigger = {
      required: true,
      notificationKind: 'CRITICAL_ESCALATION',
      findingId: top.findingId,
      affectedRelease,
      severity: top.severity,
      remediationState: top.remediationState,
      subject: `[Rippflow Security][CRITICAL ESCALATION] ${top.cveId} (${top.packageName}) — ${top.impactClass} [${top.remediationState}]`,
      reason: `Immediate critical escalation for ${top.cveId} on ${top.packageName} (impact=${top.securityImpact}, kev=${top.kevListed}).`,
    };
  } else if (actionableFindings.length > 0) {
    const top = actionableFindings[0];
    overallStatus = 'PRODUCTION_ALERT';
    trigger = {
      required: true,
      notificationKind: 'PRODUCTION_ALERT',
      findingId: top.findingId,
      affectedRelease,
      severity: top.severity,
      remediationState: top.remediationState,
      subject: `[Rippflow Security][ACTIONABLE] ${top.cveId} (${top.packageName}) — ${top.impactClass} [${top.remediationState}]`,
      reason: `${actionableFindings.length} actionable production/unknown finding(s) detected in scan ${scheduleSlotId}.`,
    };
  }

  const weeklyTrendDoc = buildWeeklyTrendSummary(runId, scheduleSlotId, affectedRelease, registryFindings);

  const criticalAlertDoc =
    criticalEscalations.length > 0
      ? {
          schemaVersion: 1,
          alertType: 'CRITICAL_ESCALATION',
          runId,
          scheduleSlotId,
          affectedRelease,
          immediateEscalationRequired: true,
          findingCount: criticalEscalations.length,
          findings: criticalEscalations.map((f) => ({
            findingId: f.findingId,
            cveId: f.cveId,
            packageName: f.packageName,
            severity: f.severity,
            kevListed: f.kevListed,
            impactClass: f.impactClass,
            securityImpact: f.securityImpact,
            lifecycleState: f.lifecycleState,
            remediationState: f.remediationState,
            deployedVersion: f.deployedVersion,
            fixedVersion: f.fixedVersion,
            wasmtimeUpdatePlanApplicable: Boolean(f.wasmtimeUpdatePlan?.applicable),
            sourceUrls: f.sourceUrls,
          })),
        }
      : null;

  const markdownReport = renderMarkdownReport({
    runId,
    scheduleSlotId,
    affectedRelease,
    overallStatus,
    coverage,
    enriched,
    criticalEscalations,
    actionableFindings,
    suppressedFindings,
    weeklyTrendDoc,
  });

  const report: Record<string, unknown> = {
    schemaVersion: 1,
    runId,
    scheduleSlotId,
    affectedRelease,
    overallStatus,
    skippedDuplicateSchedule: skippedDup,
    reporterLanguage: 'typescript',
    monitoringCoverage: coverage,
    inventorySummary: plan.inventorySummary ?? {},
    deduplicationStats: plan.deduplicationStats ?? {},
    summaryCounts: {
      totalEvaluated: enriched.length,
      criticalEscalations: criticalEscalations.length,
      actionableFindings: actionableFindings.length,
      suppressedFindings: suppressedFindings.length,
      conflictsCount: enriched.filter((f) => f.verificationStatus === 'UNVERIFIED_CONFLICT').length,
      unknownImpactCount: enriched.filter((f) => f.impactClass === 'IMPACT_UNKNOWN').length,
      promptInjectionsBlocked: enriched.filter((f) => f.promptInjectionDetected).length,
      budgetDeferredCount: enriched.filter((f) => f.budgetExhausted).length,
      timeoutUnknownCount: enriched.filter((f) => f.timeoutUnknownOutcome).length,
    },
    notificationDecision: {
      required: trigger.required,
      notificationKind: trigger.notificationKind,
      subject: trigger.subject,
      reason: trigger.reason,
    },
    findings: enriched,
    suppressedFindings,
    weeklyTrendSummary: weeklyTrendDoc,
  };

  return {
    overallStatus,
    notificationTrigger: trigger,
    report,
    markdownReport,
    criticalAlertDoc,
    weeklyTrendDoc,
  };
}

function buildWeeklyTrendSummary(
  runId: string,
  scheduleSlotId: string,
  affectedRelease: string,
  registryFindings: RegistryFindingRecord[],
): Record<string, unknown> {
  const byImpact: Record<string, number> = {};
  const byState: Record<string, number> = {};
  let openProductionCount = 0;
  let patchAvailableCount = 0;
  let unresolvedConflictsCount = 0;
  let promptInjectionsBlockedCount = 0;

  for (const r of registryFindings) {
    byImpact[r.impactClass] = (byImpact[r.impactClass] ?? 0) + 1;
    byState[r.lifecycleState] = (byState[r.lifecycleState] ?? 0) + 1;
    if (
      PRODUCTION_CLASSES.has(r.impactClass) &&
      r.lifecycleState !== 'RESOLVED' &&
      r.lifecycleState !== 'NOT_AFFECTED'
    ) {
      openProductionCount += 1;
    }
    if (r.lifecycleState === 'PATCH_AVAILABLE') {
      patchAvailableCount += 1;
    }
    const ev = (r.evidence ?? {}) as Record<string, unknown>;
    const rev = (ev.review ?? {}) as Record<string, unknown>;
    if (rev.verificationStatus === 'UNVERIFIED_CONFLICT') {
      unresolvedConflictsCount += 1;
    }
    if (ev.promptInjectionDetected) {
      promptInjectionsBlockedCount += 1;
    }
  }

  return {
    schemaVersion: 1,
    runId,
    scheduleSlotId,
    affectedRelease,
    totalTrackedFindings: registryFindings.length,
    openProductionCount,
    patchAvailableCount,
    unresolvedConflictsCount,
    promptInjectionsBlockedCount,
    countsByImpactClass: byImpact,
    countsByLifecycleState: byState,
  };
}

function renderMarkdownReport(args: {
  runId: string;
  scheduleSlotId: string;
  affectedRelease: string;
  overallStatus: string;
  coverage: MonitoringCoverage;
  enriched: EnrichedFinding[];
  criticalEscalations: EnrichedFinding[];
  actionableFindings: EnrichedFinding[];
  suppressedFindings: SuppressedEntry[];
  weeklyTrendDoc: Record<string, unknown>;
}): string {
  const lines: string[] = [];
  lines.push('# Rippflow Autonomous Supply Chain Security Report');
  lines.push('');
  lines.push(`- **Run ID:** \`${args.runId}\``);
  lines.push(`- **Schedule Slot (UTC):** \`${args.scheduleSlotId}\``);
  lines.push(`- **Affected Release:** \`${args.affectedRelease}\``);
  lines.push(`- **Overall Status:** **${args.overallStatus}**`);
  lines.push(
    `- **Monitoring Coverage Complete:** \`${String(Boolean(args.coverage.complete))}\` (failed collectors: ${
      args.coverage.failedCollectors && args.coverage.failedCollectors.length > 0
        ? args.coverage.failedCollectors.join(', ')
        : 'none'
    })`,
  );
  lines.push('');

  if (!args.coverage.complete) {
    lines.push('> **OPERATIONAL ALERT:** One or more required security intelligence feeds failed. This scan is **NOT** clean and requires collector investigation.');
    lines.push('');
  }

  lines.push('## Actionable & Critical Findings');
  lines.push('');
  if (args.actionableFindings.length === 0) {
    lines.push('No actionable production or unknown-impact findings detected in this scan.');
    lines.push('');
  } else {
    for (const f of args.actionableFindings) {
      lines.push(`### ${f.cveId} — \`${f.packageName}\` (${f.severity} | ${f.impactClass})`);
      lines.push(`- **Finding ID:** \`${f.findingId}\``);
      lines.push(`- **Lifecycle / Remediation State:** \`${f.lifecycleState}\` / \`${f.remediationState}\``);
      lines.push(
        `- **Versions:** deployed=\`${f.deployedVersion ?? 'none'}\`, repo=\`${f.repoVersion ?? 'none'}\`, affectedRange=\`${f.affectedRange}\`, fixedVersion=\`${f.fixedVersion ?? 'pending'}\``,
      );
      lines.push(`- **Security Impact:** \`${f.securityImpact}\` (CISA KEV: \`${String(f.kevListed)}\`)`);
      lines.push(
        `- **Verification:** \`${f.verificationStatus}\` (analyst=\`${f.analystModel ?? 'none'}\`, reviewer=\`${f.reviewerModel ?? 'none'}\`, overrideDeterministicVersionMatch=\`false\`)`,
      );
      if (f.promptInjectionDetected) {
        lines.push(
          `- **Security Guardrail:** Untrusted prompt injection detected and neutralized (${f.promptInjectionPatterns.join(', ')}); zero autonomous mutations permitted.`,
        );
      }
      if (f.wasmtimeUpdatePlan && f.wasmtimeUpdatePlan.applicable) {
        lines.push('- **8-Point Wasmtime AOT vs Guest Update Plan:**');
        lines.push(`  1. **Trusted Compiler Update:** ${String(f.wasmtimeUpdatePlan.trustedCompilerUpdate ?? '')}`);
        lines.push(`  2. **Execution-Only AOT Runner Rebuild:** ${String(f.wasmtimeUpdatePlan.executionOnlyAotRunnerRebuild ?? '')}`);
        lines.push(`  3. **Existing Portable Component Inventory:** ${String(f.wasmtimeUpdatePlan.existingPortableComponentInventory ?? '')}`);
        lines.push(`  4. **AOT Cache Recompilation:** ${String(f.wasmtimeUpdatePlan.aotCacheRecompilation ?? '')}`);
        lines.push(`  5. **Signature & Provenance Verification:** ${String(f.wasmtimeUpdatePlan.signatureAndProvenanceVerification ?? '')}`);
        lines.push(`  6. **Compatibility Checks:** ${String(f.wasmtimeUpdatePlan.compatibilityChecks ?? '')}`);
        lines.push(`  7. **Isolation & Governor Regression Tests:** ${String(f.wasmtimeUpdatePlan.isolationAndGovernorRegressionTests ?? '')}`);
        lines.push(`  8. **Fleet Rollout & Revocation:** ${String(f.wasmtimeUpdatePlan.fleetRolloutAndRevocation ?? '')}`);
      } else if (f.wasmtimeUpdatePlan && typeof f.wasmtimeUpdatePlan.aotVsGuestDistinction === 'string') {
        lines.push(`- **AOT vs Guest Distinction:** ${f.wasmtimeUpdatePlan.aotVsGuestDistinction}`);
      }
      if (f.sourceUrls.length > 0) {
        lines.push(`- **Authoritative Sources (${f.sources.length} feeds):** ${f.sourceUrls.join(', ')}`);
      }
      lines.push('');
    }
  }

  lines.push('## Suppressed Findings (Deterministic Non-Production / Unchanged)');
  lines.push('');
  if (args.suppressedFindings.length === 0) {
    lines.push('None.');
  } else {
    for (const s of args.suppressedFindings) {
      lines.push(`- \`${s.cveId}\` (\`${s.packageName}\`, \`${s.impactClass}\`): ${s.reason}`);
    }
  }
  lines.push('');

  lines.push('## Registry Trend Summary');
  lines.push('');
  lines.push(`- Total Tracked Findings: ${String(args.weeklyTrendDoc.totalTrackedFindings ?? 0)}`);
  lines.push(`- Open Production Findings: ${String(args.weeklyTrendDoc.openProductionCount ?? 0)}`);
  lines.push(`- Patch Available Findings: ${String(args.weeklyTrendDoc.patchAvailableCount ?? 0)}`);
  lines.push(`- Unresolved LLM Conflicts: ${String(args.weeklyTrendDoc.unresolvedConflictsCount ?? 0)}`);
  lines.push(`- Prompt Injections Neutralized: ${String(args.weeklyTrendDoc.promptInjectionsBlockedCount ?? 0)}`);
  lines.push('');
  return lines.join('\n');
}
