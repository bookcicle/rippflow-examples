import { emitLog, httpInvoke, readContextField } from 'rippflow:handler/host@1.0.0';
import {
  buildSupplyChainBundle,
  extractConfigString,
  type RegistryFindingRecord,
} from './reporter.ts';

interface ExecutionMetadata {
  abiVersion: string;
  runtimeEnv: string;
  runtimeGroup: string;
  executionId: string;
  correlationId: string;
  phase: string;
  service: string;
  shard?: string;
  attempt: number;
  ownershipEpoch: bigint | number;
}

interface InvocationContext {
  metadata: ExecutionMetadata;
  inputPointer?: string;
  optionsJson: string;
  payloadJson?: string;
}

interface HandlerOutcome {
  outcome: string;
  outputPointer?: string;
  payloadJson?: string;
  contextMutationsJson?: string;
  asyncContinuation?: unknown;
}

const HTTP_TIMEOUT_MS = 2500;

function encodeUtf8(str: string): Uint8Array {
  if (typeof TextEncoder !== 'undefined') {
    return new TextEncoder().encode(str);
  }
  const out: number[] = [];
  for (let i = 0; i < str.length; i++) {
    let cp = str.charCodeAt(i);
    if (cp >= 0xd800 && cp <= 0xdbff && i + 1 < str.length) {
      const lo = str.charCodeAt(i + 1);
      if (lo >= 0xdc00 && lo <= 0xdfff) {
        cp = ((cp - 0xd800) << 10) + (lo - 0xdc00) + 0x10000;
        i += 1;
      }
    }
    if (cp < 0x80) {
      out.push(cp);
    } else if (cp < 0x800) {
      out.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
    } else if (cp < 0x10000) {
      out.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
    } else {
      out.push(
        0xf0 | (cp >> 18),
        0x80 | ((cp >> 12) & 0x3f),
        0x80 | ((cp >> 6) & 0x3f),
        0x80 | (cp & 0x3f),
      );
    }
  }
  return new Uint8Array(out);
}

function decodeUtf8(bytes: Uint8Array): string {
  if (typeof TextDecoder !== 'undefined') {
    return new TextDecoder('utf-8').decode(bytes);
  }
  let out = '';
  let i = 0;
  while (i < bytes.length) {
    const b0 = bytes[i++];
    if (b0 < 0x80) {
      out += String.fromCharCode(b0);
    } else if ((b0 & 0xe0) === 0xc0 && i < bytes.length) {
      const b1 = bytes[i++] & 0x3f;
      out += String.fromCharCode(((b0 & 0x1f) << 6) | b1);
    } else if ((b0 & 0xf0) === 0xe0 && i + 1 < bytes.length) {
      const b1 = bytes[i++] & 0x3f;
      const b2 = bytes[i++] & 0x3f;
      out += String.fromCharCode(((b0 & 0x0f) << 12) | (b1 << 6) | b2);
    } else if ((b0 & 0xf8) === 0xf0 && i + 2 < bytes.length) {
      const b1 = bytes[i++] & 0x3f;
      const b2 = bytes[i++] & 0x3f;
      const b3 = bytes[i++] & 0x3f;
      let cp = ((b0 & 0x07) << 18) | (b1 << 12) | (b2 << 6) | b3;
      cp -= 0x10000;
      out += String.fromCharCode(0xd800 | (cp >> 10), 0xdc00 | (cp & 0x3ff));
    } else {
      out += '\ufffd';
    }
  }
  return out;
}

function makeHandlerError(
  kind: 'retryable' | 'permanent' | 'invalid-input' | 'capability-denied' | 'resource-exceeded',
  code: string,
  message: string,
  retryAfterMs?: bigint,
): never {
  throw {
    kind,
    code,
    message,
    retryAfterMs,
    detailsJson: undefined,
  };
}

function readContextString(key: string): string | undefined {
  try {
    const raw = readContextField(key);
    if (!raw) return undefined;
    const parsed: unknown = JSON.parse(raw);
    return typeof parsed === 'string' && parsed.trim().length > 0 ? parsed.trim() : undefined;
  } catch {
    return undefined;
  }
}

function invokeBroker(
  method: string,
  url: string,
  headers: Array<{ name: string; value: string }>,
  body: Uint8Array,
  idempotencyKey?: string,
): { status: number; json: Record<string, unknown> } {
  let resp: { status: number; body: Uint8Array };
  try {
    resp = httpInvoke({
      method,
      url,
      headers,
      body,
      timeoutMs: HTTP_TIMEOUT_MS,
      idempotencyKey,
      signRippflowAuth: false,
    });
  } catch (err: any) {
    const witErr = err && typeof err === 'object' && err.payload ? err.payload : err;
    const code = String(witErr?.code ?? 'HTTP_INVOKE_FAILED');
    const message = String(witErr?.message ?? err?.message ?? err);
    if (
      code === 'WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED' ||
      code === 'WASM_GOVERNOR_ADMISSION_BACKPRESSURE'
    ) {
      makeHandlerError('retryable', code, message, 50n);
    }
    const kind =
      witErr?.kind === 'retryable' ||
      witErr?.kind === 'permanent' ||
      witErr?.kind === 'invalid-input' ||
      witErr?.kind === 'capability-denied' ||
      witErr?.kind === 'resource-exceeded'
        ? witErr.kind
        : 'permanent';
    makeHandlerError(kind, code, message);
  }
  const text = decodeUtf8(resp.body);
  let parsed: Record<string, unknown> = {};
  if (text.trim().length > 0) {
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      parsed = { raw: text };
    }
  }
  return { status: resp.status, json: parsed };
}

function brokerPostJson(
  url: string,
  bodyObj: Record<string, unknown>,
  idempotencyKey?: string,
): { status: number; json: Record<string, unknown> } {
  return invokeBroker(
    'POST',
    url,
    [{ name: 'content-type', value: 'application/json' }],
    encodeUtf8(JSON.stringify(bodyObj)),
    idempotencyKey,
  );
}

function brokerGetJson(
  url: string,
  idempotencyKey?: string,
): { status: number; json: Record<string, unknown> } {
  return invokeBroker('GET', url, [], new Uint8Array(0), idempotencyKey);
}

function safePathSegment(raw: string | undefined, fallback: string): string {
  const cleaned = (raw ?? '').trim().replace(/[^A-Za-z0-9._-]/g, '_');
  if (!cleaned || cleaned === '.' || cleaned === '..') {
    return fallback;
  }
  return cleaned;
}

function handleAggregateAndNotify(
  ctx: InvocationContext,
  payload: Record<string, unknown>,
  options: Record<string, unknown>,
): HandlerOutcome {
  const rawBrokerUrl =
    extractConfigString(payload, options, 'brokerUrl') || readContextString('brokerUrl');
  if (!rawBrokerUrl) {
    makeHandlerError('invalid-input', 'MISSING_BROKER_URL', 'aggregate-and-notify requires brokerUrl');
  }
  const brokerUrl = rawBrokerUrl.replace(/\/+$/, '');
  const runId =
    extractConfigString(payload, options, 'runId') ||
    readContextString('runId') ||
    ctx.metadata.executionId;
  const runSeg = safePathSegment(runId, 'run');
  const execSeg = safePathSegment(ctx.metadata.executionId, 'exec');

  // HTTP Call 1: Read execution-scoped normalized plan artifact
  const planRel = `sc-work/${runSeg}/${execSeg}/normalized-plan.json`;
  const planResp = brokerPostJson(
    `${brokerUrl}/v1/artifacts/read-text`,
    { scope: 'output', relPath: planRel },
    `${runId}:${execSeg}:agg:read-plan`,
  );
  if (planResp.status !== 200) {
    makeHandlerError(
      'retryable',
      'PLAN_READ_FAILED',
      `broker returned HTTP ${planResp.status} reading '${planRel}'`,
      50n,
    );
  }
  const planContent = typeof planResp.json.content === 'string' ? planResp.json.content : '{}';
  const plan = JSON.parse(planContent) as Record<string, unknown>;
  const scheduleSlotId = String(plan.scheduleSlotId ?? '2026-12-03T02:00Z');
  const skippedDup = Boolean(plan.skippedDuplicateSchedule);
  const execCfg = (plan.executionConfig ?? {}) as Record<string, unknown>;

  // HTTP Call 2: Read authoritative durable findings from SQLite registry
  const findingsResp = brokerGetJson(
    `${brokerUrl}/v1/supply-chain/findings`,
    `${runId}:agg:list-findings`,
  );
  if (findingsResp.status !== 200) {
    makeHandlerError(
      'retryable',
      'FINDINGS_LIST_FAILED',
      `broker returned HTTP ${findingsResp.status} listing findings`,
      50n,
    );
  }
  const registryFindings = Array.isArray(findingsResp.json.findings)
    ? (findingsResp.json.findings as RegistryFindingRecord[])
    : [];

  const bundle = buildSupplyChainBundle({
    runId,
    plan,
    registryFindings,
  });

  const scheduleLease =
    plan.scheduleLease && typeof plan.scheduleLease === 'object'
      ? (plan.scheduleLease as Record<string, unknown>)
      : null;
  const leaseEpoch =
    scheduleLease && typeof scheduleLease.leaseEpoch === 'number'
      ? scheduleLease.leaseEpoch
      : null;
  if (scheduleLease) {
    (bundle.report as Record<string, unknown>).scheduleLease = scheduleLease;
  }

  // HTTP Call 3 (CONDITIONAL): Event-driven notification ONLY when actionable / critical / coverage failure!
  let notificationEmailDoc: Record<string, unknown>;
  if (bundle.notificationTrigger.required) {
    if (leaseEpoch === null || leaseEpoch <= 0) {
      makeHandlerError(
        'permanent',
        'LEASE_FENCED_OUT',
        'aggregate-and-notify cannot deliver notification without a positive schedule leaseEpoch',
      );
    }
    const trig = bundle.notificationTrigger;
    const notifyResp = brokerPostJson(
      `${brokerUrl}/v1/supply-chain/notify`,
      {
        scheduleSlotId,
        runId,
        executionId: ctx.metadata.executionId,
        leaseEpoch,
        findingId: trig.findingId,
        affectedRelease: trig.affectedRelease,
        severity: trig.severity,
        remediationState: trig.remediationState,
        notificationKind: trig.notificationKind,
        subject: trig.subject,
        body: {
          runId,
          scheduleSlotId,
          overallStatus: bundle.overallStatus,
          reason: trig.reason,
          summaryCounts: bundle.report.summaryCounts,
        },
      },
      `${runId}:${execSeg}:agg:notify`,
    );
    if (notifyResp.status === 409) {
      makeHandlerError(
        'permanent',
        'LEASE_FENCED_OUT',
        `notification broker fenced out stale schedule lease (HTTP 409): ${JSON.stringify(notifyResp.json)}`,
      );
    }
    if (notifyResp.status === 503 || notifyResp.status === 429) {
      makeHandlerError(
        'retryable',
        'EMAIL_DELIVERY_FAILED',
        `notification transport returned HTTP ${notifyResp.status}: ${JSON.stringify(notifyResp.json)}`,
        50n,
      );
    }
    if (notifyResp.status !== 200) {
      makeHandlerError(
        'permanent',
        'NOTIFICATION_FAILED',
        `notification broker returned HTTP ${notifyResp.status}`,
      );
    }
    const delivered = Boolean(notifyResp.json.delivered);
    const dedupSuppressed = Boolean(notifyResp.json.deduplicatedSuppressed);
    notificationEmailDoc = {
      schemaVersion: 1,
      runId,
      scheduleSlotId,
      status: delivered ? 'DELIVERED' : dedupSuppressed ? 'DEDUPLICATED_SUPPRESSED' : 'SUPPRESSED',
      delivered,
      deduplicatedSuppressed: dedupSuppressed,
      dedupKey: notifyResp.json.dedupKey ?? null,
      notificationKind: trig.notificationKind,
      subject: trig.subject,
      reason: trig.reason,
      mode: 'local_mock_delivery',
      realEmailSent: false,
      overallStatus: bundle.overallStatus,
    };
  } else {
    notificationEmailDoc = {
      schemaVersion: 1,
      runId,
      scheduleSlotId,
      status: skippedDup ? 'DUPLICATE_SCHEDULE_SKIPPED' : 'NO_NOTIFICATION_REQUIRED',
      delivered: false,
      deduplicatedSuppressed: false,
      dedupKey: null,
      notificationKind: 'NONE',
      subject: bundle.notificationTrigger.subject,
      reason: bundle.notificationTrigger.reason,
      mode: 'local_mock_delivery',
      realEmailSent: false,
      overallStatus: bundle.overallStatus,
    };
  }

  bundle.report.notificationResult = notificationEmailDoc;

  emitLog(
    'info',
    `TypeScript WASM reporter computed status=${bundle.overallStatus}, notification=${String(notificationEmailDoc.status)}`,
    JSON.stringify({
      runId,
      scheduleSlotId,
      overallStatus: bundle.overallStatus,
      notificationStatus: notificationEmailDoc.status,
      delivered: notificationEmailDoc.delivered,
    }),
  );

  // HTTP Call 4 (or 3 if clean/skipped):
  // - Skipped duplicate/overlapping runs ONLY write delivery/attempt-scoped audit artifacts under
  //   sc-skips/<runId>/<executionId>/ and NEVER touch archived sc-runs/<runId>/ or published reports.
  // - Active lease owners publish through the lease-fenced /v1/supply-chain/reports/publish endpoint,
  //   which atomically validates (scheduleSlotId, runId, executionId, leaseEpoch) + TTL expiry before updating
  //   both sc-runs/<runId>/supply-chain-report.json and published supply-chain-report.json.
  const skipScopedReportPath = `sc-skips/${runSeg}/${execSeg}/supply-chain-report.json`;
  if (skippedDup) {
    const writeResp = brokerPostJson(
      `${brokerUrl}/v1/artifacts/write-json`,
      {
        relPath: skipScopedReportPath,
        data: bundle.report,
      },
      `${runId}:${execSeg}:agg:write-report-skipped`,
    );
    if (writeResp.status !== 200) {
      makeHandlerError(
        'retryable',
        'REPORT_WRITE_FAILED',
        `broker returned HTTP ${writeResp.status} writing ${skipScopedReportPath}`,
        50n,
      );
    }
  } else {
    if (leaseEpoch === null || leaseEpoch <= 0) {
      makeHandlerError(
        'permanent',
        'LEASE_FENCED_OUT',
        'aggregate-and-notify cannot publish supply-chain-report.json without a positive schedule leaseEpoch',
      );
    }
    const pubResp = brokerPostJson(
      `${brokerUrl}/v1/supply-chain/reports/publish`,
      {
        scheduleSlotId,
        runId,
        executionId: ctx.metadata.executionId,
        leaseEpoch,
        relPath: 'supply-chain-report.json',
        data: bundle.report,
      },
      `${runId}:${execSeg}:agg:publish-report`,
    );
    if (pubResp.status === 409) {
      makeHandlerError(
        'permanent',
        'LEASE_FENCED_OUT',
        `report broker fenced out stale/expired schedule lease publishing supply-chain-report.json (HTTP 409): ${JSON.stringify(pubResp.json)}`,
      );
    }
    if (pubResp.status !== 200) {
      makeHandlerError(
        'retryable',
        'REPORT_WRITE_FAILED',
        `broker returned HTTP ${pubResp.status} publishing supply-chain-report.json`,
        50n,
      );
    }
  }

  return {
    outcome: 'completed',
    outputPointer: skippedDup ? skipScopedReportPath : 'supply-chain-report.json',
    payloadJson: JSON.stringify({
      brokerUrl,
      runId,
      scheduleSlotId,
      leaseEpoch,
      overallStatus: bundle.overallStatus,
      skippedDuplicateSchedule: skippedDup,
      skipArtifactDir: skippedDup ? `sc-skips/${runSeg}/${execSeg}` : null,
      inspectRepoRel: execCfg.inspectRepoRel ?? null,
      inspectRepoMode: execCfg.inspectRepoMode ?? null,
      markdownReport: bundle.markdownReport,
      notificationEmailDoc,
      criticalAlertDoc: bundle.criticalAlertDoc,
      weeklyTrendDoc: bundle.weeklyTrendDoc,
    }),
    contextMutationsJson: undefined,
    asyncContinuation: undefined,
  };
}

function handlePublishReports(
  ctx: InvocationContext,
  payload: Record<string, unknown>,
  options: Record<string, unknown>,
): HandlerOutcome {
  const rawBrokerUrl =
    extractConfigString(payload, options, 'brokerUrl') || readContextString('brokerUrl');
  if (!rawBrokerUrl) {
    makeHandlerError('invalid-input', 'MISSING_BROKER_URL', 'publish-reports requires brokerUrl');
  }
  const brokerUrl = rawBrokerUrl.replace(/\/+$/, '');
  const runId =
    extractConfigString(payload, options, 'runId') ||
    readContextString('runId') ||
    ctx.metadata.executionId;
  const runSeg = safePathSegment(runId, 'run');
  const execSeg = safePathSegment(ctx.metadata.executionId, 'exec');
  const scheduleSlotId =
    extractConfigString(payload, options, 'scheduleSlotId') || '2026-12-03T02:00Z';
  const overallStatus =
    extractConfigString(payload, options, 'overallStatus') || 'NO_NOTIFICATION_REQUIRED';
  const skippedDup = Boolean(payload.skippedDuplicateSchedule);
  const leaseEpoch = typeof payload.leaseEpoch === 'number' ? payload.leaseEpoch : null;

  const markdownReport =
    typeof payload.markdownReport === 'string'
      ? payload.markdownReport
      : '# Rippflow Supply Chain Security Report\n';
  const notificationEmailDoc = (payload.notificationEmailDoc ?? {
    status: overallStatus,
    delivered: false,
    realEmailSent: false,
  }) as Record<string, unknown>;
  const weeklyTrendDoc = (payload.weeklyTrendDoc ?? {
    runId,
    scheduleSlotId,
  }) as Record<string, unknown>;
  const criticalAlertDoc =
    payload.criticalAlertDoc && typeof payload.criticalAlertDoc === 'object'
      ? (payload.criticalAlertDoc as Record<string, unknown>)
      : null;

  const persistArtifact = (
    relPath: string,
    data: unknown,
    idemSuffix: string,
    errCode: string,
  ): void => {
    if (skippedDup) {
      const scopedPath = `sc-skips/${runSeg}/${execSeg}/${relPath}`;
      const resp = brokerPostJson(
        `${brokerUrl}/v1/artifacts/write-json`,
        { relPath: scopedPath, data },
        `${runId}:${execSeg}:pub:skip:${idemSuffix}`,
      );
      if (resp.status !== 200) {
        makeHandlerError('retryable', errCode, `HTTP ${resp.status} writing ${scopedPath}`, 50n);
      }
      return;
    }
    if (leaseEpoch === null || leaseEpoch <= 0) {
      makeHandlerError(
        'permanent',
        'LEASE_FENCED_OUT',
        `publish-reports cannot publish ${relPath} without a positive schedule leaseEpoch`,
      );
    }
    const resp = brokerPostJson(
      `${brokerUrl}/v1/supply-chain/reports/publish`,
      {
        scheduleSlotId,
        runId,
        executionId: ctx.metadata.executionId,
        leaseEpoch,
        relPath,
        data,
      },
      `${runId}:${execSeg}:pub:${idemSuffix}`,
    );
    if (resp.status === 409) {
      makeHandlerError(
        'permanent',
        'LEASE_FENCED_OUT',
        `report broker fenced out stale/expired schedule lease publishing ${relPath} (HTTP 409): ${JSON.stringify(resp.json)}`,
      );
    }
    if (resp.status !== 200) {
      makeHandlerError('retryable', errCode, `HTTP ${resp.status} publishing ${relPath}`, 50n);
    }
  };

  // HTTP Call 1: Write supply-chain-report.md (delivery-scoped sc-skips/ if skipped; lease-fenced publish if active)
  persistArtifact('supply-chain-report.md', markdownReport, 'write-md', 'MD_WRITE_FAILED');

  // HTTP Call 2: Write notification-email.json
  persistArtifact(
    'notification-email.json',
    notificationEmailDoc,
    'write-email',
    'EMAIL_DOC_WRITE_FAILED',
  );

  // HTTP Call 3: Write weekly-trend-summary.json
  persistArtifact(
    'weekly-trend-summary.json',
    weeklyTrendDoc,
    'write-trend',
    'TREND_WRITE_FAILED',
  );

  // HTTP Call 4 (optional): Write critical-alert.json when critical escalation triggered
  let criticalAlertWritten = false;
  if (criticalAlertDoc) {
    persistArtifact(
      'critical-alert.json',
      criticalAlertDoc,
      'write-critical',
      'CRITICAL_WRITE_FAILED',
    );
    criticalAlertWritten = true;
  }

  return {
    outcome: 'completed',
    outputPointer: skippedDup
      ? `sc-skips/${runSeg}/${execSeg}/supply-chain-report.md`
      : 'supply-chain-report.md',
    payloadJson: JSON.stringify({
      brokerUrl,
      runId,
      scheduleSlotId,
      leaseEpoch,
      overallStatus,
      skippedDuplicateSchedule: skippedDup,
      skipArtifactDir: skippedDup ? `sc-skips/${runSeg}/${execSeg}` : null,
      inspectRepoRel: payload.inspectRepoRel ?? null,
      inspectRepoMode: payload.inspectRepoMode ?? null,
      notificationStatus: notificationEmailDoc.status ?? overallStatus,
      criticalAlertWritten,
    }),
    contextMutationsJson: undefined,
    asyncContinuation: undefined,
  };
}

export const guest = {
  handle(ctx: InvocationContext): HandlerOutcome {
    try {
      const options: Record<string, unknown> = ctx.optionsJson
        ? (JSON.parse(ctx.optionsJson) as Record<string, unknown>)
        : {};
      const payload: Record<string, unknown> = ctx.payloadJson
        ? (JSON.parse(ctx.payloadJson) as Record<string, unknown>)
        : {};

      const stage =
        ctx.metadata.phase === 'publish-reports' ||
        ctx.metadata.phase === 'publish_reports' ||
        options.stage === 'publish-reports'
          ? 'publish-reports'
          : 'aggregate-and-notify';

      if (stage === 'publish-reports') {
        return handlePublishReports(ctx, payload, options);
      }
      return handleAggregateAndNotify(ctx, payload, options);
    } catch (err: any) {
      if (
        err &&
        typeof err === 'object' &&
        (err.kind === 'retryable' ||
          err.kind === 'permanent' ||
          err.kind === 'invalid-input' ||
          err.kind === 'capability-denied' ||
          err.kind === 'resource-exceeded')
      ) {
        throw err;
      }
      const msg = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
      try {
        emitLog('error', `TypeScript WASM reporter unhandled error: ${msg}`, undefined);
      } catch {
        // ignore log errors
      }
      throw {
        kind: 'permanent',
        code: 'TS_UNHANDLED_EXCEPTION',
        message: msg,
        retryAfterMs: undefined,
        detailsJson: undefined,
      };
    }
  },
};
