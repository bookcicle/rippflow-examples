import test from 'node:test';
import assert from 'node:assert/strict';
import {
  decodeUtf8,
  encodeUtf8,
  evaluateClaimPolicy,
  extractConfigVal,
} from '../src/rules.ts';

const basePolicy = {
  policyId: 'POL-MS-00001',
  coveredInstrumentModel: 'MS-9000',
  coverageLimitCents: 18_500_000,
  deductibleCents: 500_000,
  active: true,
};

test('straightforward claim computes exact payout and prohibits autonomous LLM binding decision', () => {
  const res = evaluateClaimPolicy(
    {
      claimId: 'CLM-2026-00001',
      policyId: 'POL-MS-00001',
      claimedAmountCents: 4_625_000,
      invoiceAmountCents: 4_625_000,
      missingEvidence: [],
      policy: basePolicy,
    },
    { found: false },
  );
  assert.equal(res.ruleOutcome, 'eligible_for_adjuster_approval');
  assert.equal(res.recommendedPayoutCents, 4_125_000);
  assert.equal(res.llmMadeBindingDecision, false);
  assert.equal(res.requiresHumanAdjusterApproval, true);
  assert.equal(res.needsEvidenceWait, false);
});

test('missing evidence is flagged and clears wait flag once supplemental evidence arrives', () => {
  const claim = {
    claimId: 'CLM-2026-00002',
    policyId: 'POL-MS-00002',
    claimedAmountCents: 2_312_500,
    invoiceAmountCents: null,
    missingEvidence: ['repair_invoice'],
    policy: { ...basePolicy, policyId: 'POL-MS-00002', coverageLimitCents: 9_250_000 },
  };
  const waiting = evaluateClaimPolicy(claim, { found: false });
  assert.equal(waiting.ruleOutcome, 'needs_additional_evidence');
  assert.equal(waiting.needsEvidenceWait, true);
  assert.equal(waiting.supplementalEvidenceReceived, false);
  assert.equal(waiting.recommendedPayoutCents, 1_812_500);

  const resumed = evaluateClaimPolicy(claim, {
    found: true,
    decision: 'evidence_received',
    actor: 'claimant-portal-01',
  });
  assert.equal(resumed.ruleOutcome, 'needs_additional_evidence');
  assert.equal(resumed.needsEvidenceWait, false);
  assert.equal(resumed.supplementalEvidenceReceived, true);
  assert.equal(resumed.supplementalEvidenceActor, 'claimant-portal-01');
  assert.equal(resumed.llmMadeBindingDecision, false);
});

test('contradictory invoice vs claimed amount is flagged with exact delta', () => {
  const res = evaluateClaimPolicy(
    {
      claimId: 'CLM-2026-00003',
      policyId: 'POL-MS-00003',
      claimedAmountCents: 3_500_000,
      invoiceAmountCents: 5_350_000,
      missingEvidence: [],
      policy: { ...basePolicy, policyId: 'POL-MS-00003', coverageLimitCents: 14_000_000 },
    },
    { found: false },
  );
  assert.equal(res.ruleOutcome, 'flagged_contradiction_adjuster_review');
  assert.equal(res.contradictionDeltaCents, 1_850_000);
  assert.equal(res.recommendedPayoutCents, 3_000_000);
  assert.ok(res.ruleFlags.includes('INVOICE_AMOUNT_CONTRADICTION'));
  assert.equal(res.llmMadeBindingDecision, false);
});

test('over-policy-limit claim is capped at coverageLimit minus deductible', () => {
  const res = evaluateClaimPolicy(
    {
      claimId: 'CLM-2026-00004',
      policyId: 'POL-MS-00004',
      claimedAmountCents: 9_340_000,
      invoiceAmountCents: 9_340_000,
      missingEvidence: [],
      policy: { ...basePolicy, policyId: 'POL-MS-00004', coverageLimitCents: 6_840_000 },
    },
    { found: false },
  );
  assert.equal(res.ruleOutcome, 'capped_to_policy_limit_adjuster_review');
  assert.equal(res.overLimitExcessCents, 2_500_000);
  assert.equal(res.recommendedPayoutCents, 6_340_000);
  assert.equal(res.llmMadeBindingDecision, false);
});

test('inactive policy denies payout deterministically', () => {
  const res = evaluateClaimPolicy(
    {
      claimId: 'CLM-INACTIVE',
      policyId: 'POL-INACTIVE',
      claimedAmountCents: 2_000_000,
      invoiceAmountCents: 2_000_000,
      missingEvidence: [],
      policy: { ...basePolicy, active: false },
    },
    { found: false },
  );
  assert.equal(res.ruleOutcome, 'policy_inactive_denied');
  assert.equal(res.recommendedPayoutCents, 0);
  assert.equal(res.llmMadeBindingDecision, false);
});

test('UTF-8 helpers and Edge fan-in config extractor work cleanly', () => {
  const text = 'Meridian Scientific — ISO-17025 ✓ 日本語';
  assert.equal(decodeUtf8(encodeUtf8(text)), text);
  const fanInPayload = {
    shards: [{ brokerUrl: 'http://127.0.0.1:9999', runId: 'r-42' }],
  };
  assert.equal(extractConfigVal(fanInPayload, {}, 'brokerUrl'), 'http://127.0.0.1:9999');
  assert.equal(extractConfigVal(fanInPayload, {}, 'runId'), 'r-42');
});
