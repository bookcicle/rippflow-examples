import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildEvaluationReport,
  deduplicateCells,
  extractConfigString,
  scoreCell,
} from './scoring.ts';

test('scores valid JSON cell with exact keys and case-insensitive keywords to 1.0', () => {
  const result = scoreCell({
    cellId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1',
    shardId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1',
    taskId: 'EVAL-EXT-01',
    category: 'structured_extraction',
    provider: 'mock-alpha',
    model: 'meridian-fast-v1',
    status: 'completed',
    providerExecutionMode: 'deterministic_mock',
    latencyMs: 18,
    usage: { totalTokens: 80, costMicroUsd: 42 },
    expectedJsonKeys: ['instrumentModel', 'tempK', 'status'],
    expectedKeywords: ['MS-9000', '294.5', 'nominal'],
    rawText: JSON.stringify({
      instrumentModel: 'MS-9000',
      tempK: 294.5,
      status: 'NOMINAL',
    }),
  });

  assert.equal(result.validJson, true);
  assert.equal(result.keyScore, 0.5);
  assert.equal(result.keywordScore, 0.5);
  assert.equal(result.qualityScore, 1.0);
  assert.deepEqual(result.missingKeys, []);
  assert.deepEqual(result.missingKeywords, []);
});

test('assigns partial score for missing keys/keywords and zero for invalid JSON keys', () => {
  const partial = scoreCell({
    cellId: 'EVAL-JSON-02__mock-alpha__meridian-fast-v1',
    status: 'completed',
    expectedJsonKeys: ['deviceId', 'severity', 'requiresEscalation'],
    expectedKeywords: ['MS-DEV-00002', 'high'],
    rawText: JSON.stringify({ deviceId: 'MS-DEV-00002', severity: 'low' }),
  });

  assert.equal(partial.validJson, true);
  assert.equal(partial.keyScore, 0.3333);
  assert.equal(partial.keywordScore, 0.25);
  assert.equal(partial.qualityScore, 0.5833);
  assert.deepEqual(partial.missingKeys, ['requiresEscalation']);
  assert.deepEqual(partial.missingKeywords, ['high']);

  const invalidJson = scoreCell({
    cellId: 'EVAL-BROKEN',
    status: 'completed',
    expectedJsonKeys: ['summary'],
    expectedKeywords: ['deterministic'],
    rawText: 'not valid json but mentions deterministic',
  });

  assert.equal(invalidJson.validJson, false);
  assert.equal(invalidJson.keyScore, 0);
  assert.equal(invalidJson.keywordScore, 0.5);
  assert.equal(invalidJson.qualityScore, 0.5);
});

test('deduplicates duplicate cell deliveries and prefers completed over skipped', () => {
  const { cells, duplicatesDeduplicated } = deduplicateCells([
    {
      cellId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1',
      shardId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1__dup',
      status: 'budget_exhausted_skipped',
      attempt: 1,
    },
    {
      cellId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1',
      shardId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1',
      status: 'completed',
      attempt: 1,
      rawText: '{"ok":true}',
    },
  ]);

  assert.equal(duplicatesDeduplicated, 1);
  assert.equal(cells.length, 1);
  assert.equal(cells[0].status, 'completed');
});

test('aggregates model summaries, budget skips, fallbacks, and mock separation', () => {
  const report = buildEvaluationReport({
    runId: 'run-test',
    datasetId: 'meridian-eval-v1',
    budgetSnapshot: {
      enforcementScope: 'application_level_host_broker',
      maxAuthorizedMicroUsd: 5000,
      committedMicroUsd: 250,
    },
    rawCells: [
      {
        cellId: 'EVAL-EXT-01__mock-alpha__meridian-fast-v1',
        taskId: 'EVAL-EXT-01',
        category: 'structured_extraction',
        requestedProvider: 'mock-alpha',
        requestedModel: 'meridian-fast-v1',
        provider: 'mock-alpha',
        model: 'meridian-fast-v1',
        status: 'completed',
        providerExecutionMode: 'deterministic_mock',
        latencyMs: 18,
        usage: { totalTokens: 60, costMicroUsd: 100 },
        expectedJsonKeys: ['instrumentModel'],
        expectedKeywords: ['MS-9000'],
        rawText: '{"instrumentModel":"MS-9000"}',
      },
      {
        cellId: 'EVAL-EXT-01__mock-beta__meridian-pro-v2',
        taskId: 'EVAL-EXT-01',
        category: 'structured_extraction',
        requestedProvider: 'mock-beta',
        requestedModel: 'meridian-pro-v2',
        provider: 'mock-alpha',
        model: 'meridian-fast-v1',
        fallbackUsed: true,
        status: 'completed',
        providerExecutionMode: 'deterministic_mock',
        latencyMs: 18,
        usage: { totalTokens: 60, costMicroUsd: 150 },
        expectedJsonKeys: ['instrumentModel'],
        expectedKeywords: ['MS-9000'],
        rawText: '{"instrumentModel":"MS-9000"}',
      },
      {
        cellId: 'EVAL-JSON-02__mock-beta__meridian-pro-v2',
        taskId: 'EVAL-JSON-02',
        category: 'json_generation',
        requestedProvider: 'mock-beta',
        requestedModel: 'meridian-pro-v2',
        provider: 'mock-beta',
        model: 'meridian-pro-v2',
        status: 'budget_exhausted_skipped',
        providerExecutionMode: 'deterministic_mock',
        expectedJsonKeys: ['deviceId'],
        expectedKeywords: ['MS-DEV-00002'],
      },
    ],
  });

  assert.equal(report.providerExecutionMode, 'deterministic_mock');
  assert.equal(report.budgetEnforcementScope, 'application_level_host_broker');
  assert.equal(report.partialReport, true);
  assert.equal(report.totalCells, 3);
  assert.equal(report.completedCells, 2);
  assert.equal(report.skippedBudgetCells, 1);
  assert.equal(report.fallbackCells, 1);
  assert.equal(report.modelSummaries.length, 2);
  const beta = report.modelSummaries.find((m) => m.provider === 'mock-beta');
  assert.ok(beta);
  assert.equal(beta.fallbackCells, 1);
  assert.equal(beta.skippedBudgetCells, 1);
  assert.equal(beta.avgQualityScore, 1);
});

test('extractConfigString handles EdgeExecutor fan-in shards envelope', () => {
  const payload = {
    shards: [
      { brokerUrl: 'http://127.0.0.1:41234', runId: 'run-fan-in' },
    ],
  };
  assert.equal(extractConfigString(payload, {}, 'brokerUrl'), 'http://127.0.0.1:41234');
  assert.equal(extractConfigString(payload, {}, 'runId'), 'run-fan-in');
});
