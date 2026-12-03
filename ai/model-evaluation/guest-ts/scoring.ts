export interface CellUsage {
  promptTokens?: number;
  completionTokens?: number;
  totalTokens?: number;
  costMicroUsd?: number;
}

export interface RawCellArtifact {
  cellId?: string;
  shardId?: string;
  runId?: string;
  datasetId?: string;
  taskId?: string;
  category?: string;
  requestedProvider?: string;
  requestedModel?: string;
  provider?: string;
  model?: string;
  fallbackUsed?: boolean;
  fallbackReason?: string | null;
  status?: string;
  providerExecutionMode?: string;
  budgetEnforcementScope?: string;
  attempt?: number;
  ownershipEpoch?: number;
  logicalTimestampMs?: number;
  idempotencyKey?: string;
  idempotencyCacheHit?: boolean;
  responseId?: string | null;
  latencyMs?: number;
  usage?: CellUsage;
  expectedJsonKeys?: string[];
  expectedKeywords?: string[];
  rawText?: string;
  structuredOutput?: unknown;
  unknownBillingOutcome?: boolean;
  errorCode?: string | null;
  errorMessage?: string | null;
}

export interface ScoredCellResult {
  cellId: string;
  shardId: string;
  taskId: string;
  category: string;
  requestedProvider: string;
  requestedModel: string;
  provider: string;
  model: string;
  status: string;
  fallbackUsed: boolean;
  fallbackReason: string | null;
  providerExecutionMode: string;
  idempotencyCacheHit: boolean;
  validJson: boolean;
  keyScore: number;
  keywordScore: number;
  qualityScore: number;
  matchedKeys: string[];
  missingKeys: string[];
  matchedKeywords: string[];
  missingKeywords: string[];
  latencyMs: number;
  totalTokens: number;
  costMicroUsd: number;
  unknownBillingOutcome: boolean;
  errorCode: string | null;
}

export interface ModelSummary {
  provider: string;
  model: string;
  totalCells: number;
  completedCells: number;
  skippedBudgetCells: number;
  timeoutUnknownCells: number;
  fallbackCells: number;
  avgQualityScore: number;
  avgLatencyMs: number;
  totalTokens: number;
  totalCostMicroUsd: number;
  costPerQualityPoint: number | null;
}

export interface CategorySummary {
  category: string;
  totalCells: number;
  completedCells: number;
  avgQualityScore: number;
}

export interface EvaluationReport {
  schemaVersion: number;
  runId: string;
  datasetId: string;
  providerExecutionMode: string;
  liveProviderResultsIncluded: boolean;
  simulatedPerformanceDisclaimer: string;
  budgetEnforcementScope: string;
  evaluatorComponent: string;
  scorerComponent: string;
  partialReport: boolean;
  totalCells: number;
  completedCells: number;
  skippedBudgetCells: number;
  timeoutUnknownCells: number;
  fallbackCells: number;
  duplicatesDeduplicated: number;
  budgetSnapshot: Record<string, unknown>;
  modelSummaries: ModelSummary[];
  categorySummaries: CategorySummary[];
  results: ScoredCellResult[];
}

export function round4(n: number): number {
  return Math.round(n * 10000) / 10000;
}

export function extractConfigValue(
  payload: Record<string, unknown>,
  options: Record<string, unknown>,
  key: string,
): unknown {
  if (payload[key] !== undefined && payload[key] !== null) {
    return payload[key];
  }
  if (options[key] !== undefined && options[key] !== null) {
    return options[key];
  }
  const shards = payload.shards;
  if (Array.isArray(shards)) {
    for (const item of shards) {
      if (item && typeof item === 'object') {
        const val = (item as Record<string, unknown>)[key];
        if (val !== undefined && val !== null) {
          return val;
        }
      }
    }
  }
  const byShard = payload.byShard;
  if (byShard && typeof byShard === 'object') {
    for (const item of Object.values(byShard as Record<string, unknown>)) {
      if (item && typeof item === 'object') {
        const val = (item as Record<string, unknown>)[key];
        if (val !== undefined && val !== null) {
          return val;
        }
      }
    }
  }
  const inputs = payload.inputs;
  if (inputs && typeof inputs === 'object') {
    for (const dep of Object.values(inputs as Record<string, unknown>)) {
      if (dep && typeof dep === 'object') {
        const found = extractConfigValue(dep as Record<string, unknown>, {}, key);
        if (found !== undefined && found !== null) {
          return found;
        }
      }
    }
  }
  return undefined;
}

export function extractConfigString(
  payload: Record<string, unknown>,
  options: Record<string, unknown>,
  key: string,
): string | undefined {
  const val = extractConfigValue(payload, options, key);
  return typeof val === 'string' && val.trim().length > 0 ? val.trim() : undefined;
}

function cellPriority(cell: RawCellArtifact): number {
  let score = 0;
  if (cell.status === 'completed') {
    score += 1_000_000;
  } else if (cell.status === 'timeout_unknown_billing_outcome') {
    score += 100_000;
  }
  score += Math.min(cell.ownershipEpoch ?? 1, 99) * 1_000;
  score += Math.min(cell.attempt ?? 1, 99) * 10;
  const shardId = cell.shardId ?? '';
  if (!shardId.includes('__dup') && !shardId.includes('::dup')) {
    score += 5;
  }
  return score;
}

export function deduplicateCells(rawCells: RawCellArtifact[]): {
  cells: RawCellArtifact[];
  duplicatesDeduplicated: number;
} {
  const byId = new Map<string, RawCellArtifact>();
  let duplicatesDeduplicated = 0;

  for (const cell of rawCells) {
    const key = (cell.cellId || cell.shardId || '').trim();
    if (!key) {
      continue;
    }
    const existing = byId.get(key);
    if (!existing) {
      byId.set(key, cell);
    } else {
      duplicatesDeduplicated += 1;
      if (cellPriority(cell) > cellPriority(existing)) {
        byId.set(key, cell);
      }
    }
  }

  const cells = Array.from(byId.entries())
    .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
    .map((entry) => entry[1]);

  return { cells, duplicatesDeduplicated };
}

export function scoreCell(cell: RawCellArtifact): ScoredCellResult {
  const cellId = cell.cellId || cell.shardId || 'unknown-cell';
  const shardId = cell.shardId || cellId;
  const taskId = cell.taskId || 'UNKNOWN-TASK';
  const category = cell.category || 'unknown';
  const requestedProvider = cell.requestedProvider || cell.provider || 'unknown';
  const requestedModel = cell.requestedModel || cell.model || 'unknown';
  const provider = cell.provider || requestedProvider;
  const model = cell.model || requestedModel;
  const status = cell.status || 'failed';
  const expectedJsonKeys = Array.isArray(cell.expectedJsonKeys) ? cell.expectedJsonKeys : [];
  const expectedKeywords = Array.isArray(cell.expectedKeywords) ? cell.expectedKeywords : [];
  const usage = cell.usage || {};
  const totalTokens = Number(usage.totalTokens ?? 0) || 0;
  const costMicroUsd = Number(usage.costMicroUsd ?? 0) || 0;
  const latencyMs = Number(cell.latencyMs ?? 0) || 0;

  if (status !== 'completed') {
    return {
      cellId,
      shardId,
      taskId,
      category,
      requestedProvider,
      requestedModel,
      provider,
      model,
      status,
      fallbackUsed: Boolean(cell.fallbackUsed),
      fallbackReason: cell.fallbackReason ?? null,
      providerExecutionMode: cell.providerExecutionMode || 'deterministic_mock',
      idempotencyCacheHit: Boolean(cell.idempotencyCacheHit),
      validJson: false,
      keyScore: 0,
      keywordScore: 0,
      qualityScore: 0,
      matchedKeys: [],
      missingKeys: [...expectedJsonKeys],
      matchedKeywords: [],
      missingKeywords: [...expectedKeywords],
      latencyMs,
      totalTokens,
      costMicroUsd,
      unknownBillingOutcome: Boolean(cell.unknownBillingOutcome),
      errorCode: cell.errorCode ?? null,
    };
  }

  let parsedObj: Record<string, unknown> | null = null;
  const rawText = typeof cell.rawText === 'string' ? cell.rawText : '';
  if (rawText.trim().length > 0) {
    try {
      const parsed: unknown = JSON.parse(rawText);
      if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
        parsedObj = parsed as Record<string, unknown>;
      }
    } catch {
      parsedObj = null;
    }
  } else if (
    cell.structuredOutput !== null &&
    cell.structuredOutput !== undefined &&
    typeof cell.structuredOutput === 'object' &&
    !Array.isArray(cell.structuredOutput)
  ) {
    parsedObj = cell.structuredOutput as Record<string, unknown>;
  }

  const validJson = parsedObj !== null;
  const matchedKeys: string[] = [];
  const missingKeys: string[] = [];

  for (const key of expectedJsonKeys) {
    if (
      parsedObj !== null &&
      Object.prototype.hasOwnProperty.call(parsedObj, key) &&
      parsedObj[key] !== undefined &&
      parsedObj[key] !== null
    ) {
      matchedKeys.push(key);
    } else {
      missingKeys.push(key);
    }
  }

  const keyScore = validJson
    ? expectedJsonKeys.length === 0
      ? 0.5
      : round4(0.5 * (matchedKeys.length / expectedJsonKeys.length))
    : 0;

  const haystack = (
    rawText.length > 0 ? rawText : JSON.stringify(cell.structuredOutput ?? '')
  ).toLowerCase();

  const matchedKeywords: string[] = [];
  const missingKeywords: string[] = [];
  for (const kw of expectedKeywords) {
    if (haystack.includes(kw.toLowerCase())) {
      matchedKeywords.push(kw);
    } else {
      missingKeywords.push(kw);
    }
  }

  const keywordScore =
    expectedKeywords.length === 0
      ? 0.5
      : round4(0.5 * (matchedKeywords.length / expectedKeywords.length));

  const qualityScore = round4(keyScore + keywordScore);

  return {
    cellId,
    shardId,
    taskId,
    category,
    requestedProvider,
    requestedModel,
    provider,
    model,
    status,
    fallbackUsed: Boolean(cell.fallbackUsed),
    fallbackReason: cell.fallbackReason ?? null,
    providerExecutionMode: cell.providerExecutionMode || 'deterministic_mock',
    idempotencyCacheHit: Boolean(cell.idempotencyCacheHit),
    validJson,
    keyScore,
    keywordScore,
    qualityScore,
    matchedKeys,
    missingKeys,
    matchedKeywords,
    missingKeywords,
    latencyMs,
    totalTokens,
    costMicroUsd,
    unknownBillingOutcome: Boolean(cell.unknownBillingOutcome),
    errorCode: cell.errorCode ?? null,
  };
}

export function buildEvaluationReport(args: {
  runId: string;
  datasetId: string;
  rawCells: RawCellArtifact[];
  budgetSnapshot: Record<string, unknown>;
}): EvaluationReport {
  const { cells, duplicatesDeduplicated } = deduplicateCells(args.rawCells);
  const scored = cells.map(scoreCell);

  let completedCells = 0;
  let skippedBudgetCells = 0;
  let timeoutUnknownCells = 0;
  let fallbackCells = 0;
  let hasLiveProvider = false;

  const modelBuckets = new Map<
    string,
    {
      provider: string;
      model: string;
      totalCells: number;
      completedCells: number;
      skippedBudgetCells: number;
      timeoutUnknownCells: number;
      fallbackCells: number;
      qualitySum: number;
      latencySum: number;
      totalTokens: number;
      totalCostMicroUsd: number;
    }
  >();

  const categoryBuckets = new Map<
    string,
    {
      category: string;
      totalCells: number;
      completedCells: number;
      qualitySum: number;
    }
  >();

  for (const r of scored) {
    if (r.providerExecutionMode !== 'deterministic_mock') {
      hasLiveProvider = true;
    }
    if (r.status === 'completed') {
      completedCells += 1;
    } else if (r.status === 'budget_exhausted_skipped') {
      skippedBudgetCells += 1;
    } else if (r.status === 'timeout_unknown_billing_outcome') {
      timeoutUnknownCells += 1;
    }
    if (r.fallbackUsed) {
      fallbackCells += 1;
    }

    const mKey = `${r.requestedProvider}:${r.requestedModel}`;
    let mb = modelBuckets.get(mKey);
    if (!mb) {
      mb = {
        provider: r.requestedProvider,
        model: r.requestedModel,
        totalCells: 0,
        completedCells: 0,
        skippedBudgetCells: 0,
        timeoutUnknownCells: 0,
        fallbackCells: 0,
        qualitySum: 0,
        latencySum: 0,
        totalTokens: 0,
        totalCostMicroUsd: 0,
      };
      modelBuckets.set(mKey, mb);
    }
    mb.totalCells += 1;
    if (r.status === 'completed') {
      mb.completedCells += 1;
      mb.qualitySum += r.qualityScore;
      mb.latencySum += r.latencyMs;
    } else if (r.status === 'budget_exhausted_skipped') {
      mb.skippedBudgetCells += 1;
    } else if (r.status === 'timeout_unknown_billing_outcome') {
      mb.timeoutUnknownCells += 1;
    }
    if (r.fallbackUsed) {
      mb.fallbackCells += 1;
    }
    mb.totalTokens += r.totalTokens;
    mb.totalCostMicroUsd += r.costMicroUsd;

    let cb = categoryBuckets.get(r.category);
    if (!cb) {
      cb = {
        category: r.category,
        totalCells: 0,
        completedCells: 0,
        qualitySum: 0,
      };
      categoryBuckets.set(r.category, cb);
    }
    cb.totalCells += 1;
    if (r.status === 'completed') {
      cb.completedCells += 1;
      cb.qualitySum += r.qualityScore;
    }
  }

  const modelSummaries: ModelSummary[] = Array.from(modelBuckets.entries())
    .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
    .map(([, b]) => ({
      provider: b.provider,
      model: b.model,
      totalCells: b.totalCells,
      completedCells: b.completedCells,
      skippedBudgetCells: b.skippedBudgetCells,
      timeoutUnknownCells: b.timeoutUnknownCells,
      fallbackCells: b.fallbackCells,
      avgQualityScore: b.completedCells > 0 ? round4(b.qualitySum / b.completedCells) : 0,
      avgLatencyMs: b.completedCells > 0 ? round4(b.latencySum / b.completedCells) : 0,
      totalTokens: b.totalTokens,
      totalCostMicroUsd: b.totalCostMicroUsd,
      costPerQualityPoint:
        b.qualitySum > 0 ? round4(b.totalCostMicroUsd / b.qualitySum) : null,
    }));

  const categorySummaries: CategorySummary[] = Array.from(categoryBuckets.entries())
    .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
    .map(([, b]) => ({
      category: b.category,
      totalCells: b.totalCells,
      completedCells: b.completedCells,
      avgQualityScore: b.completedCells > 0 ? round4(b.qualitySum / b.completedCells) : 0,
    }));

  return {
    schemaVersion: 1,
    runId: args.runId,
    datasetId: args.datasetId,
    providerExecutionMode: hasLiveProvider ? 'mixed_or_live' : 'deterministic_mock',
    liveProviderResultsIncluded: hasLiveProvider,
    simulatedPerformanceDisclaimer:
      'Simulated deterministic_mock provider metrics are strictly separated from real measured commercial LLM provider performance.',
    budgetEnforcementScope: 'application_level_host_broker',
    evaluatorComponent: 'dist/evaluator_rust.wasm',
    scorerComponent: 'dist/scorer_ts.wasm',
    partialReport: skippedBudgetCells > 0 || timeoutUnknownCells > 0,
    totalCells: scored.length,
    completedCells,
    skippedBudgetCells,
    timeoutUnknownCells,
    fallbackCells,
    duplicatesDeduplicated,
    budgetSnapshot: args.budgetSnapshot,
    modelSummaries,
    categorySummaries,
    results: scored,
  };
}
