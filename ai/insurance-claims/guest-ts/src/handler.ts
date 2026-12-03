import { emitLog, httpInvoke } from 'rippflow:handler/host@1.0.0';
import {
  decodeUtf8,
  encodeUtf8,
  evaluateClaimPolicy,
  extractConfigVal,
  type ClaimPolicyAssessment,
  type EvidenceGateStatus,
  type ExtractedClaimRecord,
} from './rules.ts';

interface HandlerOutcome {
  outcome: string;
  outputPointer?: string;
  payloadJson?: string;
  contextMutationsJson?: string;
  asyncContinuation?: unknown;
}

function httpPostJson(url: string, body: Record<string, unknown>, idempotencyKey: string): { status: number; json: any } {
  const resp = httpInvoke({
    method: 'POST',
    url,
    headers: [{ name: 'Content-Type', value: 'application/json' }],
    body: encodeUtf8(JSON.stringify(body)),
    timeoutMs: 2800,
    idempotencyKey,
    signRippflowAuth: false,
  });
  const text = decodeUtf8(resp.body);
  let parsed: any = {};
  try {
    parsed = text ? JSON.parse(text) : {};
  } catch {
    parsed = { rawText: text };
  }
  return { status: resp.status, json: parsed };
}

function httpGetJson(url: string, idempotencyKey: string): { status: number; json: any } {
  const resp = httpInvoke({
    method: 'GET',
    url,
    headers: [{ name: 'Accept', value: 'application/json' }],
    body: new Uint8Array(0),
    timeoutMs: 2800,
    idempotencyKey,
    signRippflowAuth: false,
  });
  const text = decodeUtf8(resp.body);
  let parsed: any = {};
  try {
    parsed = text ? JSON.parse(text) : {};
  } catch {
    parsed = { rawText: text };
  }
  return { status: resp.status, json: parsed };
}

function sanitizeGateToken(raw: string): string {
  return raw.replace(/[^A-Za-z0-9_-]/g, '-');
}

export const guest = {
  handle(ctx: any): HandlerOutcome {
    try {
      return handleEvaluatePolicyRules(ctx);
    } catch (err: any) {
      if (err && typeof err === 'object' && typeof err.kind === 'string') {
        throw err;
      }
      throw {
        kind: 'permanent',
        code: 'TS_GUEST_EXCEPTION',
        message: err && err.message ? String(err.message) : String(err),
      };
    }
  },
};

function handleEvaluatePolicyRules(ctx: any): HandlerOutcome {
    const options: Record<string, any> = ctx.optionsJson ? JSON.parse(ctx.optionsJson) : {};
    const payload: Record<string, any> = ctx.payloadJson ? JSON.parse(ctx.payloadJson) : {};

    const brokerUrlRaw = extractConfigVal(payload, options, 'brokerUrl');
    if (typeof brokerUrlRaw !== 'string' || !brokerUrlRaw.trim()) {
      throw {
        kind: 'invalid-input',
        code: 'MISSING_BROKER_URL',
        message: 'evaluate-policy-rules requires brokerUrl in payload or options',
      };
    }
    const brokerUrl = brokerUrlRaw.trim().replace(/\/+$/, '');

    const runIdRaw = extractConfigVal(payload, options, 'runId');
    const runId =
      typeof runIdRaw === 'string' && runIdRaw.trim()
        ? runIdRaw.trim()
        : sanitizeGateToken(String(ctx.metadata.executionId || 'run'));

    const evidenceGateIdRaw = extractConfigVal(payload, options, 'evidenceGateId');
    const evidenceGateId =
      typeof evidenceGateIdRaw === 'string' && evidenceGateIdRaw.trim()
        ? evidenceGateIdRaw.trim()
        : `evidence-${sanitizeGateToken(runId)}`;

    const adjusterGateIdRaw = extractConfigVal(payload, options, 'adjusterGateId');
    const adjusterGateId =
      typeof adjusterGateIdRaw === 'string' && adjusterGateIdRaw.trim()
        ? adjusterGateIdRaw.trim()
        : `adjuster-${sanitizeGateToken(runId)}`;

    const enforceEvidenceGate = Boolean(extractConfigVal(payload, options, 'enforceEvidenceGate'));
    const adjusterAdapterConfig = extractConfigVal(payload, options, 'adjusterAdapterConfig') ?? null;

    // HTTP Call 1/4: List all extracted claim records from the parallel extract-documents fan-out
    const extractedDir = `claims-work/${runId}/extracted`;
    const listRes = httpPostJson(
      `${brokerUrl}/v1/artifacts/list-json`,
      { relDir: extractedDir },
      `${runId}:policy:list-extracted`,
    );
    if (listRes.status !== 200 || !Array.isArray(listRes.json.items)) {
      throw {
        kind: 'permanent',
        code: 'LIST_EXTRACTED_FAILED',
        message: `broker returned HTTP ${listRes.status} listing ${extractedDir}`,
      };
    }

    const items: ExtractedClaimRecord[] = listRes.json.items;
    if (items.length === 0) {
      throw {
        kind: 'permanent',
        code: 'NO_EXTRACTED_CLAIMS',
        message: `no extracted claims found in ${extractedDir}`,
      };
    }

    // Sort deterministically by claimId
    items.sort((a, b) => String(a.claimId || '').localeCompare(String(b.claimId || '')));

    const anyMissingEvidence = items.some(
      (item) => Array.isArray(item.missingEvidence) && item.missingEvidence.length > 0,
    );

    // HTTP Call 2/4 (only when missing evidence exists): Check supplemental evidence callback gate
    let evidenceGate: EvidenceGateStatus = { found: false };
    if (anyMissingEvidence) {
      const evRes = httpGetJson(
        `${brokerUrl}/v1/approvals/status?gateId=${evidenceGateId}`,
        `${runId}:policy:check-evidence-gate`,
      );
      if (evRes.status !== 200) {
        throw {
          kind: 'permanent',
          code: 'EVIDENCE_GATE_CHECK_FAILED',
          message: `broker returned HTTP ${evRes.status} checking evidence gate ${evidenceGateId}`,
        };
      }
      if (evRes.json.found && evRes.json.record) {
        evidenceGate = {
          found: true,
          decision: String(evRes.json.record.decision || ''),
          actor: String(evRes.json.record.actor || ''),
          callbackId: String(evRes.json.record.callbackId || ''),
          payload: evRes.json.record.payload ?? null,
        };
      }
    }

    const assessments: ClaimPolicyAssessment[] = items.map((item) =>
      evaluateClaimPolicy(item, evidenceGate),
    );
    const pendingEvidenceClaimIds = assessments
      .filter((a) => a.needsEvidenceWait)
      .map((a) => a.claimId);

    const assessmentsRelPath = `claims-work/${runId}/policy-assessments.json`;
    const assessmentBundle = {
      schemaVersion: 1,
      runId,
      evaluatedAtLogicalMs: Number(ctx.metadata.logicalTimestampMs || 0n),
      policyEngineRuntime: 'typescript-wasm-micro',
      llmMadeBindingDecision: false,
      requiresHumanAdjusterApproval: true,
      evidenceGateId,
      adjusterGateId,
      assessedCount: assessments.length,
      pendingEvidenceClaimIds,
      assessments,
    };

    // HTTP Call 3/4: Persist deterministic policy assessments artifact
    const writeRes = httpPostJson(
      `${brokerUrl}/v1/artifacts/write-json`,
      { relPath: assessmentsRelPath, data: assessmentBundle },
      `${runId}:policy:write-assessments`,
    );
    if (writeRes.status !== 200) {
      throw {
        kind: 'permanent',
        code: 'WRITE_ASSESSMENTS_FAILED',
        message: `broker returned HTTP ${writeRes.status} writing ${assessmentsRelPath}`,
      };
    }

    emitLog(
      'info',
      'deterministic policy rules evaluated in TypeScript WASM',
      JSON.stringify({
        runId,
        assessedCount: assessments.length,
        pendingEvidenceCount: pendingEvidenceClaimIds.length,
        outcomes: assessments.map((a) => ({ claimId: a.claimId, ruleOutcome: a.ruleOutcome })),
        llmMadeBindingDecision: false,
      }),
    );

    // When strict evidence gating is enabled and supplemental evidence has not yet arrived,
    // fail closed after persisting the `needs_additional_evidence` assessment so durable
    // recovery (`rippflow edge recover`) resumes cleanly once the supplemental evidence event arrives.
    if (enforceEvidenceGate && pendingEvidenceClaimIds.length > 0) {
      throw {
        kind: 'permanent',
        code: 'EVIDENCE_WAIT_REQUIRED',
        message: `claims awaiting supplemental evidence on gate '${evidenceGateId}': ${pendingEvidenceClaimIds.join(', ')}`,
      };
    }

    const outPayload: Record<string, unknown> = {
      brokerUrl,
      runId,
      adjusterGateId,
      evidenceGateId,
      enforceEvidenceGate,
      assessedCount: assessments.length,
      assessmentsPath: assessmentsRelPath,
      assessmentsSha256: writeRes.json.sha256 ?? null,
      pendingEvidenceClaimIds,
      requiresHumanAdjusterApproval: true,
      llmMadeBindingDecision: false,
      policyEngineRuntime: 'typescript-wasm-micro',
    };
    if (adjusterAdapterConfig !== null) {
      outPayload.adjusterAdapterConfig = adjusterAdapterConfig;
    }

    return {
      outcome: 'completed',
      outputPointer: assessmentsRelPath,
      payloadJson: JSON.stringify(outPayload),
      contextMutationsJson: undefined,
      asyncContinuation: undefined,
    };
}
