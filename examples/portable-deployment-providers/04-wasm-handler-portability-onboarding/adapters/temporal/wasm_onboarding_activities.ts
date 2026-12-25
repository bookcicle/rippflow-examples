// @rippflow-handler-classification: ADAPTED_HANDLER_EXECUTED
// Customer-owned Temporal WASI 0.2 Activity wrapper reusing `local_parity_handlers.wasm` untouched.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { ApplicationFailure, Context } from '@temporalio/activity';

export const RIPPFLOW_HANDLER_CLASSIFICATION = 'ADAPTED_HANDLER_EXECUTED' as const;
export const REUSES_ORIGINAL_WASM_ARTIFACT = true as const;
export const BUSINESS_LOGIC_REWRITTEN = false as const;

const PINNED_WASM_SHA256 = 'b5906c13243095b346724bc326f113057021e1bb5f9c96a17f6e7afbf502acca';

export interface TemporalActivityInvocationMeta {
  readonly workflowName: string;
  readonly workflowVersion: string;
  readonly workflowId: string;
  readonly stepId: string;
  readonly service: string;
  readonly shard: string;
  readonly loopIteration: number;
  readonly idempotencyKey: string;
  readonly staticInputs: Record<string, unknown>;
}

function invokeWasmComponent(
  service: string,
  input: unknown,
  meta: TemporalActivityInvocationMeta,
): unknown {
  const attempt = Context.current().info.attempt;
  const packagedWasm = path.resolve(
    __dirname,
    '../../wasm',
    service.replace(/[^A-Za-z0-9]+/g, '_'),
    'local_parity_handlers.wasm',
  );
  const repoWasm = path.resolve(
    __dirname,
    '../../../../local-parity-reference/dist/local_parity_handlers.wasm',
  );
  const wasmAbs =
    (process.env.RIPPFLOW_WASM_ARTIFACT_PATH &&
      fs.existsSync(process.env.RIPPFLOW_WASM_ARTIFACT_PATH) &&
      process.env.RIPPFLOW_WASM_ARTIFACT_PATH) ||
    (fs.existsSync(packagedWasm) ? packagedWasm : repoWasm);
  const actualSha = createHash('sha256').update(fs.readFileSync(wasmAbs)).digest('hex');
  if (actualSha !== PINNED_WASM_SHA256) {
    throw ApplicationFailure.nonRetryable(
      `WASM SHA-256 mismatch: expected ${PINNED_WASM_SHA256}, got ${actualSha}`,
      'WasmDigestMismatchError',
    );
  }
  const packagedHostBin = path.resolve(
    __dirname,
    '../../bin',
    process.platform === 'win32' ? 'rippflow-wasm-host.exe' : 'rippflow-wasm-host',
  );
  const hostBin =
    (process.env.RIPPFLOW_WASM_HOST_BIN &&
      fs.existsSync(process.env.RIPPFLOW_WASM_HOST_BIN) &&
      process.env.RIPPFLOW_WASM_HOST_BIN) ||
    (fs.existsSync(packagedHostBin) && packagedHostBin) ||
    (process.env.RIPPFLOW_NATIVE_BIN &&
      fs.existsSync(process.env.RIPPFLOW_NATIVE_BIN) &&
      process.env.RIPPFLOW_NATIVE_BIN) ||
    'rippflow-wasm-host';
  const proc = spawnSync(
    hostBin,
    [
      'wasm',
      'invoke',
      '--wasm',
      wasmAbs,
      '--sha256',
      PINNED_WASM_SHA256,
      '--service',
      service,
      '--phase',
      meta.stepId,
      '--workflow-name',
      meta.workflowName,
      '--workflow-version',
      meta.workflowVersion,
      '--execution-id',
      meta.workflowId,
      '--shard',
      meta.shard || 'root',
      '--attempt',
      String(attempt),
      '--loop-count',
      String(meta.loopIteration || 0),
      '--guest-profile',
      'wasm-micro',
      '--options',
      JSON.stringify(meta.staticInputs ?? {}),
      '--stdin-payload',
      '--merge-context-mutations',
      '--json',
    ],
    {
      input: JSON.stringify(input === undefined ? null : input),
      encoding: 'utf8',
      timeout: 30000,
    },
  );
  if (proc.error) {
    throw ApplicationFailure.retryable(proc.error.message, 'WasmHostSpawnError');
  }
  const parsed = JSON.parse((proc.stdout || '{}').trim());
  if (parsed.ok) {
    return {
      __rippflowOutcome: parsed.outcome || 'completed',
      payload: 'payload' in parsed ? parsed.payload : input,
    };
  }
  if (parsed.retryable) {
    throw ApplicationFailure.retryable(
      parsed.message || 'Retryable WASM error',
      parsed.code || 'RetryableWasmError',
    );
  }
  throw ApplicationFailure.nonRetryable(
    parsed.message || 'Permanent WASM error',
    parsed.code || 'NonRetryableActivityError',
  );
}

export async function provisionWorkspace(
  input: unknown,
  meta: TemporalActivityInvocationMeta,
): Promise<unknown> {
  return invokeWasmComponent('onboarding.provision_workspace', input, meta);
}

export async function verifyKyc(
  input: unknown,
  meta: TemporalActivityInvocationMeta,
): Promise<unknown> {
  return invokeWasmComponent('onboarding.verify_kyc', input, meta);
}

export async function compensateWorkspace(
  input: unknown,
  meta: TemporalActivityInvocationMeta,
): Promise<unknown> {
  return invokeWasmComponent('onboarding.compensate_workspace', input, meta);
}

export async function activateAccount(
  input: unknown,
  meta: TemporalActivityInvocationMeta,
): Promise<unknown> {
  return invokeWasmComponent('onboarding.activate_account', input, meta);
}
