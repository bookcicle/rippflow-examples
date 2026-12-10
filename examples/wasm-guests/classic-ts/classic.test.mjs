import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { evaluateClassicTsPhase, sha256HexUtf8 } from './logic.ts';

test('pure-TS SHA-256 matches Node crypto SHA-256 exactly', () => {
  const sample = 'exec-1:verify-balance:stmt-feb.pdf:0:{"dpi":300}';
  const expected = crypto.createHash('sha256').update(sample).digest('hex');
  assert.equal(sha256HexUtf8(sample), expected);
});

test('polyglot verify-balance reworks stmt-feb.pdf at loop 0 and completes at loop 1', () => {
  const r0 = evaluateClassicTsPhase({
    executionId: 'run-1',
    phase: 'verify-balance',
    service: 'simulated.balance_auditor',
    shard: 'stmt-feb.pdf',
    loopCount: 0,
    options: { dpi: 300 },
  });
  assert.equal(r0.outcome, 'rework');
  assert.equal(r0.payload.runtime, 'wasm-typescript');
  assert.equal(r0.payload.reason, 'balance_mismatch_low_dpi');

  const r1 = evaluateClassicTsPhase({
    executionId: 'run-1',
    phase: 'verify-balance',
    service: 'simulated.balance_auditor',
    shard: 'stmt-feb.pdf',
    loopCount: 1,
    options: { dpi: 600 },
  });
  assert.equal(r1.outcome, 'completed');
});

test('fatal-crash.bin fails permanently on process-item', () => {
  assert.throws(
    () =>
      evaluateClassicTsPhase({
        executionId: 'run-1',
        phase: 'process-item',
        service: 'simulated.processor',
        shard: 'fatal-crash.bin',
        loopCount: 0,
        options: {},
      }),
    (err) => err && err.code === 'SIMULATED_FATAL_CRASH' && err.kind === 'permanent',
  );
});
