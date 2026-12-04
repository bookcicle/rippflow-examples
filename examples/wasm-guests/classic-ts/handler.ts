import { emitLog } from 'rippflow:handler/host@1.0.0';
import { evaluateClassicTsPhase } from './logic.ts';

interface ExecutionMetadata {
  executionId: string;
  phase: string;
  service: string;
  shard?: string;
  loopCount: number;
}

interface InvocationContext {
  metadata: ExecutionMetadata;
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

export const guest = {
  handle(ctx: InvocationContext): HandlerOutcome {
    const options = (() => {
      try {
        const parsed = JSON.parse(ctx.optionsJson || '{}');
        return parsed && typeof parsed === 'object' ? parsed : {};
      } catch {
        return {};
      }
    })();

    const result = evaluateClassicTsPhase({
      executionId: ctx.metadata.executionId || 'local-run',
      phase: ctx.metadata.phase || 'unknown',
      service: ctx.metadata.service || 'classic-ts-wasm',
      shard: ctx.metadata.shard || 'default',
      loopCount: Number(ctx.metadata.loopCount || 0),
      options,
    });

    try {
      emitLog(
        'info',
        `wasm-typescript phase=${ctx.metadata.phase} shard=${ctx.metadata.shard ?? 'default'} outcome=${result.outcome}`,
        undefined,
      );
    } catch {
      // ignore log budget issues in test harness
    }

    return {
      outcome: result.outcome,
      outputPointer: result.outputPointer,
      payloadJson: JSON.stringify(result.payload),
      contextMutationsJson: undefined,
      asyncContinuation: undefined,
    };
  },
};
