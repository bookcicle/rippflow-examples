import { emitLog, httpInvoke, readContextField } from 'rippflow:handler/host@1.0.0';
import {
  buildEvaluationReport,
  extractConfigString,
  type RawCellArtifact,
} from './scoring.ts';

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

export const guest = {
  handle(ctx: InvocationContext): HandlerOutcome {
    try {
      const options: Record<string, unknown> = ctx.optionsJson
        ? (JSON.parse(ctx.optionsJson) as Record<string, unknown>)
        : {};
      const payload: Record<string, unknown> = ctx.payloadJson
        ? (JSON.parse(ctx.payloadJson) as Record<string, unknown>)
        : {};

      const rawBrokerUrl =
        extractConfigString(payload, options, 'brokerUrl') || readContextString('brokerUrl');
      if (!rawBrokerUrl) {
        makeHandlerError(
          'invalid-input',
          'MISSING_BROKER_URL',
          `score-and-report requires brokerUrl (optionsKeys=${Object.keys(options).join(',')}, payloadKeys=${Object.keys(payload).join(',')})`,
        );
      }
      const brokerUrl = rawBrokerUrl.replace(/\/+$/, '');
      const runId =
        extractConfigString(payload, options, 'runId') ||
        readContextString('runId') ||
        ctx.metadata.executionId;
      const datasetId =
        extractConfigString(payload, options, 'datasetId') ||
        readContextString('datasetId') ||
        'meridian-eval-v1';
      const reportRelPath =
        extractConfigString(payload, options, 'reportRelPath') ||
        readContextString('reportRelPath') ||
        'model-evaluation-report.json';

      // Call 1 (HTTP): List all cell evaluation artifacts written by Rust evaluate-cell shards
      const cellsDir = `eval-cells/${runId}`;
      const listResp = brokerPostJson(
        `${brokerUrl}/v1/artifacts/list-json`,
        { relDir: cellsDir },
        `${runId}:score:list-cells`,
      );
      if (listResp.status !== 200) {
        makeHandlerError(
          'permanent',
          'LIST_CELLS_FAILED',
          `broker returned HTTP ${listResp.status} listing '${cellsDir}'`,
        );
      }
      const rawItems = Array.isArray(listResp.json.items)
        ? (listResp.json.items as RawCellArtifact[])
        : [];

      // Call 2 (HTTP): Read authoritative shared budget snapshot from host broker
      const budgetResp = brokerGetJson(
        `${brokerUrl}/v1/budget/snapshot`,
        `${runId}:score:budget-snapshot`,
      );
      if (budgetResp.status !== 200) {
        makeHandlerError(
          'permanent',
          'BUDGET_SNAPSHOT_FAILED',
          `broker returned HTTP ${budgetResp.status} reading budget snapshot`,
        );
      }

      const report = buildEvaluationReport({
        runId,
        datasetId,
        rawCells: rawItems,
        budgetSnapshot: budgetResp.json,
      });

      emitLog(
        'info',
        `TypeScript WASM scorer aggregated ${report.totalCells} unique cells (${report.completedCells} completed, ${report.skippedBudgetCells} budget-skipped, ${report.timeoutUnknownCells} timeout-unknown, ${report.duplicatesDeduplicated} duplicates removed)`,
        JSON.stringify({
          runId,
          datasetId,
          scorerLanguage: 'typescript',
          totalCells: report.totalCells,
          completedCells: report.completedCells,
          skippedBudgetCells: report.skippedBudgetCells,
          timeoutUnknownCells: report.timeoutUnknownCells,
          fallbackCells: report.fallbackCells,
          duplicatesDeduplicated: report.duplicatesDeduplicated,
          providerExecutionMode: report.providerExecutionMode,
        }),
      );

      // Call 3 (HTTP): Write deterministic evaluation report artifact
      const writeResp = brokerPostJson(
        `${brokerUrl}/v1/artifacts/write-json`,
        {
          relPath: reportRelPath,
          data: report,
        },
        `${runId}:score:write-report`,
      );
      if (writeResp.status !== 200) {
        makeHandlerError(
          'retryable',
          'REPORT_WRITE_FAILED',
          `broker returned HTTP ${writeResp.status} writing '${reportRelPath}'`,
          50n,
        );
      }

      return {
        outcome: 'completed',
        outputPointer: reportRelPath,
        payloadJson: JSON.stringify({
          runId: report.runId,
          datasetId: report.datasetId,
          reportRelPath,
          providerExecutionMode: report.providerExecutionMode,
          budgetEnforcementScope: report.budgetEnforcementScope,
          scorerLanguage: 'typescript',
          partialReport: report.partialReport,
          totalCells: report.totalCells,
          completedCells: report.completedCells,
          skippedBudgetCells: report.skippedBudgetCells,
          timeoutUnknownCells: report.timeoutUnknownCells,
          fallbackCells: report.fallbackCells,
          duplicatesDeduplicated: report.duplicatesDeduplicated,
          modelSummaries: report.modelSummaries,
          budgetSnapshot: report.budgetSnapshot,
        }),
        contextMutationsJson: undefined,
        asyncContinuation: undefined,
      };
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
        emitLog('error', `TypeScript WASM scorer unhandled error: ${msg}`, undefined);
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
