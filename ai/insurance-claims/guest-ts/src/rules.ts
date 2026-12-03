/**
 * Pure deterministic Meridian Scientific Insurance Policy Rules Engine.
 *
 * CRITICAL DOMAIN INVARIANT:
 * This deterministic TypeScript rules module computes policy coverage, deductible
 * offsets, missing-evidence flags, and invoice contradiction flags. LLMs NEVER make
 * legally binding insurance decisions; every output marks:
 *   - `llmMadeBindingDecision: false`
 *   - `requiresHumanAdjusterApproval: true`
 */

export interface PolicyTerms {
  policyId: string;
  coveredInstrumentModel?: string;
  coverageLimitCents: number;
  deductibleCents: number;
  active: boolean;
  effectiveFrom?: string;
  effectiveUntil?: string;
}

export interface ExtractedClaimRecord {
  claimId: string;
  policyId: string;
  incidentDate?: string;
  instrumentModel?: string;
  claimedAmountCents: number;
  invoiceAmountCents: number | null;
  invoiceNumber?: string | null;
  missingEvidence: string[];
  docRefs?: unknown[];
  policy: PolicyTerms;
  llmExtraction?: unknown;
}

export interface EvidenceGateStatus {
  found: boolean;
  decision?: string;
  actor?: string;
  callbackId?: string;
  payload?: Record<string, unknown> | null;
}

export interface ClaimPolicyAssessment {
  claimId: string;
  policyId: string;
  policyActive: boolean;
  ruleOutcome: string;
  ruleFlags: string[];
  claimedAmountCents: number;
  invoiceAmountCents: number | null;
  contradictionDeltaCents: number | null;
  coverageLimitCents: number;
  deductibleCents: number;
  overLimitExcessCents: number;
  recommendedPayoutCents: number;
  missingEvidence: string[];
  supplementalEvidenceReceived: boolean;
  supplementalEvidenceActor: string | null;
  needsEvidenceWait: boolean;
  llmMadeBindingDecision: false;
  requiresHumanAdjusterApproval: true;
  policyEngineRuntime: 'typescript-wasm-micro';
  docRefs: unknown[];
  llmExtraction: unknown;
}

const _textEncoder: any = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;
const _textDecoder: any = typeof TextDecoder !== 'undefined' ? new TextDecoder('utf-8') : null;

export function encodeUtf8(str: string): Uint8Array {
  if (_textEncoder) {
    return _textEncoder.encode(str);
  }
  const bytes: number[] = [];
  for (let i = 0; i < str.length; i++) {
    let cp = str.charCodeAt(i);
    if (cp >= 0xd800 && cp <= 0xdbff && i + 1 < str.length) {
      const next = str.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        cp = 0x10000 + ((cp - 0xd800) << 10) + (next - 0xdc00);
        i++;
      }
    }
    if (cp < 0x80) {
      bytes.push(cp);
    } else if (cp < 0x800) {
      bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
    } else if (cp < 0x10000) {
      bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
    } else {
      bytes.push(
        0xf0 | (cp >> 18),
        0x80 | ((cp >> 12) & 0x3f),
        0x80 | ((cp >> 6) & 0x3f),
        0x80 | (cp & 0x3f),
      );
    }
  }
  return new Uint8Array(bytes);
}

export function decodeUtf8(bytes: Uint8Array): string {
  if (_textDecoder) {
    return _textDecoder.decode(bytes);
  }
  let out = '';
  let i = 0;
  while (i < bytes.length) {
    const b0 = bytes[i++];
    if (b0 < 0x80) {
      out += String.fromCharCode(b0);
    } else if ((b0 & 0xe0) === 0xc0 && i < bytes.length) {
      const b1 = bytes[i++];
      out += String.fromCharCode(((b0 & 0x1f) << 6) | (b1 & 0x3f));
    } else if ((b0 & 0xf0) === 0xe0 && i + 1 < bytes.length) {
      const b1 = bytes[i++];
      const b2 = bytes[i++];
      out += String.fromCharCode(((b0 & 0x0f) << 12) | ((b1 & 0x3f) << 6) | (b2 & 0x3f));
    } else if ((b0 & 0xf8) === 0xf0 && i + 2 < bytes.length) {
      const b1 = bytes[i++];
      const b2 = bytes[i++];
      const b3 = bytes[i++];
      const cp = (((b0 & 0x07) << 18) | ((b1 & 0x3f) << 12) | ((b2 & 0x3f) << 6) | (b3 & 0x3f)) - 0x10000;
      out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff));
    } else {
      out += '\ufffd';
    }
  }
  return out;
}

/**
 * Resolves a configuration value across `payload`, `options`, or `EdgeExecutor` fan-in
 * envelopes (`payload.shards[0]`, `payload.byShard.<first>`) so the TypeScript WASM guest
 * works identically in both `rippflow dev` and `rippflow edge run` / `edge recover`.
 */
export function extractConfigVal(
  payload: Record<string, any>,
  options: Record<string, any>,
  key: string,
): unknown {
  if (payload && payload[key] !== undefined && payload[key] !== null) {
    return payload[key];
  }
  if (options && options[key] !== undefined && options[key] !== null) {
    return options[key];
  }
  if (payload && Array.isArray(payload.shards)) {
    for (const item of payload.shards) {
      if (item && typeof item === 'object' && item[key] !== undefined && item[key] !== null) {
        return item[key];
      }
    }
  }
  if (payload && payload.byShard && typeof payload.byShard === 'object') {
    for (const item of Object.values(payload.byShard)) {
      if (item && typeof item === 'object' && (item as any)[key] !== undefined && (item as any)[key] !== null) {
        return (item as any)[key];
      }
    }
  }
  return undefined;
}

export function evaluateClaimPolicy(
  extracted: ExtractedClaimRecord,
  evidenceGate: EvidenceGateStatus,
): ClaimPolicyAssessment {
  const policy = extracted.policy || ({} as PolicyTerms);
  const policyActive = Boolean(policy.active);
  const coverageLimitCents = Math.max(0, Math.trunc(Number(policy.coverageLimitCents || 0)));
  const deductibleCents = Math.max(0, Math.trunc(Number(policy.deductibleCents || 0)));
  const claimedAmountCents = Math.max(0, Math.trunc(Number(extracted.claimedAmountCents || 0)));
  const invoiceAmountCents =
    extracted.invoiceAmountCents === null || extracted.invoiceAmountCents === undefined
      ? null
      : Math.trunc(Number(extracted.invoiceAmountCents));

  const missingEvidence = Array.isArray(extracted.missingEvidence)
    ? extracted.missingEvidence.map((x) => String(x))
    : [];

  const ruleFlags: string[] = [];

  if (!policyActive) {
    ruleFlags.push('POLICY_INACTIVE');
    return {
      claimId: String(extracted.claimId || ''),
      policyId: String(extracted.policyId || policy.policyId || ''),
      policyActive: false,
      ruleOutcome: 'policy_inactive_denied',
      ruleFlags,
      claimedAmountCents,
      invoiceAmountCents,
      contradictionDeltaCents:
        invoiceAmountCents !== null ? invoiceAmountCents - claimedAmountCents : null,
      coverageLimitCents,
      deductibleCents,
      overLimitExcessCents: Math.max(0, claimedAmountCents - coverageLimitCents),
      recommendedPayoutCents: 0,
      missingEvidence,
      supplementalEvidenceReceived: false,
      supplementalEvidenceActor: null,
      needsEvidenceWait: false,
      llmMadeBindingDecision: false,
      requiresHumanAdjusterApproval: true,
      policyEngineRuntime: 'typescript-wasm-micro',
      docRefs: Array.isArray(extracted.docRefs) ? extracted.docRefs : [],
      llmExtraction: extracted.llmExtraction ?? null,
    };
  }

  const cappedAmountCents = Math.min(claimedAmountCents, coverageLimitCents);
  const recommendedPayoutCents = Math.max(0, cappedAmountCents - deductibleCents);
  const overLimitExcessCents = Math.max(0, claimedAmountCents - coverageLimitCents);
  const contradictionDeltaCents =
    invoiceAmountCents !== null ? invoiceAmountCents - claimedAmountCents : null;
  const hasContradiction = invoiceAmountCents !== null && invoiceAmountCents !== claimedAmountCents;
  const isOverLimit = claimedAmountCents > coverageLimitCents;

  const supplementalEvidenceReceived =
    missingEvidence.length > 0 &&
    Boolean(evidenceGate.found) &&
    (evidenceGate.decision === 'evidence_received' || evidenceGate.decision === 'approved');

  if (missingEvidence.length > 0) {
    ruleFlags.push('MISSING_EVIDENCE');
    if (supplementalEvidenceReceived) {
      ruleFlags.push('SUPPLEMENTAL_EVIDENCE_RECEIVED');
    }
  }
  if (hasContradiction) {
    ruleFlags.push('INVOICE_AMOUNT_CONTRADICTION');
  }
  if (isOverLimit) {
    ruleFlags.push('EXCEEDS_COVERAGE_LIMIT');
  }

  let ruleOutcome = 'eligible_for_adjuster_approval';
  if (missingEvidence.length > 0) {
    ruleOutcome = 'needs_additional_evidence';
  } else if (hasContradiction) {
    ruleOutcome = 'flagged_contradiction_adjuster_review';
  } else if (isOverLimit) {
    ruleOutcome = 'capped_to_policy_limit_adjuster_review';
  }

  return {
    claimId: String(extracted.claimId || ''),
    policyId: String(extracted.policyId || policy.policyId || ''),
    policyActive: true,
    ruleOutcome,
    ruleFlags,
    claimedAmountCents,
    invoiceAmountCents,
    contradictionDeltaCents,
    coverageLimitCents,
    deductibleCents,
    overLimitExcessCents,
    recommendedPayoutCents,
    missingEvidence,
    supplementalEvidenceReceived,
    supplementalEvidenceActor: supplementalEvidenceReceived ? String(evidenceGate.actor || 'claimant-portal') : null,
    needsEvidenceWait: missingEvidence.length > 0 && !supplementalEvidenceReceived,
    llmMadeBindingDecision: false,
    requiresHumanAdjusterApproval: true,
    policyEngineRuntime: 'typescript-wasm-micro',
    docRefs: Array.isArray(extracted.docRefs) ? extracted.docRefs : [],
    llmExtraction: extracted.llmExtraction ?? null,
  };
}
