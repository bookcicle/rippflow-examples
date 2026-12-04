# Reference Application 06 — AI Model Evaluation and Benchmarking (Polyglot Rust + TypeScript WASM)

A production-grade **polyglot WASM-first** AI model evaluation and benchmarking pipeline running on Rippflow's WASI 0.2 Component Model runtime (`rippflow:handler@1.0.0`, `wasm-micro`).

- **Rust WASM (`dist/evaluator_rust.wasm`)** plans the evaluation matrix across all 7 Meridian Scientific task categories and executes per-shard provider evaluations with atomic budget reservations, HTTP 429 retry handling, HTTP 503 automatic model fallback, HTTP 402 graceful partial skips, HTTP 504 conservative timeout retention, and fail-closed live-provider gating.
- **TypeScript WASM (`dist/scorer_ts.wasm`)** compiled via Node 24 `stripTypeScriptTypes` + `@bytecodealliance/componentize-js` (`disableFeatures: ['http', 'fetch-event']`) performs the terminal `fan_in_all` deterministic rubric scoring, duplicate cell deduplication, per-model cost/latency/quality aggregation, and report publication.

## Architecture

```mermaid
flowchart LR
    A["load-matrix<br/>(scope: root)<br/>Rust WASM: eval.rust"] --> B["prepare-cell<br/>(scope: per_shard)<br/>Rust WASM: eval.rust"]
    B --> C["llm-evaluate<br/>(scope: per_shard)<br/>async_tool: llm_inference"]
    C --> D["record-cell<br/>(scope: per_shard)<br/>Rust WASM: eval.rust"]
    D --> E["score-and-report<br/>(scope: fan_in_all, terminal)<br/>TypeScript WASM: eval.scorer_ts"]
    C <-->|dispatch + HMAC callback| W["rf-llm-worker<br/>(bundled mock or local live)"]
```

### Polyglot WASM Components (Strict `wasm-micro`)

| Service | Component Path | Language & Toolchain | Size | Pinned SHA-256 | Max HTTP Calls / Invocation |
|---|---|---|---|---|---|
| `eval.rust` | `dist/evaluator_rust.wasm` | Rust (`wasm32-wasip2`, `wit-bindgen 0.57.1`) | 226,012 bytes (~221 KiB) | `a11cc0996b504469fbf58537d13c2d53238b3ce8d22e328bdc3959ee381a4252` | 2 (`load-matrix`), 1 (`prepare-cell`), 2 (`record-cell`) |
| `eval.scorer_ts` | `dist/scorer_ts.wasm` | TypeScript (Node 24 + `@bytecodealliance/componentize-js ^0.24.0`, `disableFeatures: ['http', 'fetch-event']`) | 11,492,891 bytes (~11.0 MiB) | Source+WIT bundle `73267b34f7062470...`, lockfile `92dcf04a472d275d...` (see `certification/certified-wasm-digests.json`) | 3 (`score-and-report`) |
| `llm_inference` | `../../scripts/llm_async_launcher.py` | External `async_tool` binding (`handlers.json` local mock / `handlers.local-live.json` external live worker) | — | *(stable logical worker binding; zero workflow/WASM edits across providers)* | — |

Every invocation stays strictly inside Rippflow's `wasm-micro` envelope: **32 MiB** linear memory, **50M** fuel, **5,000 ms** timeout, **64** max host calls, **4** max external HTTP calls, **0** filesystem preopens, **0** environment variables.

## Explicit Scope Boundaries

1. **Simulated vs Live Provider Separation:** All local and CI runs use `deterministic_mock` models (`mock-alpha:meridian-fast-v1`, `mock-beta:meridian-pro-v2`, `mock-gamma:meridian-reasoner-v1`). Every report stamps `"providerExecutionMode": "deterministic_mock"` and `"liveProviderResultsIncluded": false`. Live commercial providers fail closed (`LIVE_LLM_DISABLED`, `LIVE_LLM_BUDGET_REQUIRED`, `LIVE_LLM_HOST_CAPABILITY_DENIED`, plus Wasmtime outbound host allowlist denial).
2. **Budget Enforcement Scope:** Declarative Cloud Control-Plane budgets/limits live in `workflow.yaml` (`rippflow controls validate workflow.yaml --json`). Local and Edge SQLite runs enforce atomic concurrent budgets at the host-broker boundary (`rf-broker` `AtomicBudgetLedger`), explicitly stamped `"budgetEnforcementScope": "application_level_host_broker"`. `workflow.json` mirrors the identical 3-phase DAG without cloud-only `controls:` so it validates and runs cleanly on `rippflow edge run --db` and `rippflow edge recover --db`.

## Evaluation Categories (Meridian Scientific `eval/dataset-v1.json`)

All 7 synthetic categories are evaluated across all configured models (21 cells by default) and deterministically scored inside `dist/scorer_ts.wasm` (`keyScore` `0.0..0.5` for valid JSON + presence of every `expectedJsonKeys` entry, plus `keywordScore` `0.0..0.5` for case-insensitive presence of every `expectedKeywords` entry = `qualityScore` `0.0..1.0`):

1. `EVAL-EXT-01` — `structured_extraction`
2. `EVAL-JSON-02` — `json_generation`
3. `EVAL-CLS-03` — `classification`
4. `EVAL-SUM-04` — `summarization`
5. `EVAL-RSN-05` — `reasoning`
6. `EVAL-CODE-06` — `code_generation`
7. `EVAL-MULTI-07` — `multilingual`

## Build, Validate, and Run

### 1. Build Both WASM Components

```bash
# Rust WASM evaluator
cd guest-rust
cargo test
cargo build --target wasm32-wasip2 --release
cp target/wasm32-wasip2/release/model_eval_rust_guest.wasm ../dist/evaluator_rust.wasm

# TypeScript WASM scorer
cd ../guest-ts
npm install --no-audit --no-fund
npm test
npm run build
```

### 2. Validate Workflows, Controls, Handlers, and Pinned WASM Artifacts

```bash
RIPPFLOW=../../../rippflow-cli/target/release/rippflow

$RIPPFLOW validate workflow.json --json
$RIPPFLOW validate workflow.yaml --json
$RIPPFLOW controls validate workflow.yaml --json
$RIPPFLOW doctor --handlers handlers.json
$RIPPFLOW doctor --handlers handlers.local-live.json
$RIPPFLOW edge validate --workflow-def workflow.json --handlers handlers.json --json
$RIPPFLOW wasm validate dist/evaluator_rust.wasm --sha256 a11cc0996b504469fbf58537d13c2d53238b3ce8d22e328bdc3959ee381a4252 --json
$RIPPFLOW wasm validate dist/scorer_ts.wasm --json
```

### 3. Execute the Full 10-Scenario End-to-End & Failure-Injection Suite (Default Mock Mode)

```bash
python3 tests/run_scenarios.py
# Or from repository root:
scripts/rf-examples run model-evaluation
scripts/rf-examples run model-evaluation --representative
```

### 4. Run with a real model

Mock mode is the strict default (`handlers.json` bundled deterministic mock worker, `0` outbound provider calls even when credentials exist). Live mode runs the **exact same canonical [`workflow.yaml`](workflow.yaml)** and **exact same WASM guests** (`dist/evaluator_rust.wasm`, `dist/scorer_ts.wasm`), swapping only to [`handlers.local-live.json`](handlers.local-live.json) + `rf-llm-worker` (`models: ["async:primary"]`) — verified PASS across all three live providers with zero workflow or WASM changes:

```bash
# AWS Bedrock (verified PASS: us.amazon.nova-micro-v1:0, 735 ms inference, qualityScore 1.0)
# Requires `aws sso login --profile <profile>`
scripts/rf-examples run model-evaluation --mode live \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 2 --max-retries 1 --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.10

# Google Gemini (verified PASS: gemini-2.5-flash-lite, 455 ms inference, qualityScore 1.0)
# Requires GEMINI_API_KEY or GOOGLE_GEMINI_API_KEY
scripts/rf-examples run model-evaluation --mode live \
  --provider gemini --model gemini-2.5-flash-lite \
  --max-requests 2 --max-retries 1 --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.10

# OpenAI (verified PASS: gpt-4o-mini, 1,921 ms inference, qualityScore 1.0)
# Requires OPENAI_API_KEY
scripts/rf-examples run model-evaluation --mode live \
  --provider openai --model gpt-4o-mini \
  --max-requests 2 --max-retries 1 --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.10

# Or connect to an independently started rf-llm-worker:
#   ./shared/target/release/rf-llm-worker --listen 127.0.0.1:49200 --mode live --provider gemini --model gemini-2.5-flash-lite --max-requests 2 --max-retries 1 --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.10
#   scripts/rf-examples run model-evaluation --mode live --provider gemini --model gemini-2.5-flash-lite --worker-url http://127.0.0.1:49200
```

- **Hard ceilings vs. estimated spend guardrail:** `--max-requests` (per upstream attempt), `--max-retries` (`<= 1`, pre-acceptance only; HTTP `5xx` and timeouts halt without retry), `--max-input-tokens`, `--max-output-tokens`, and `--upstream-timeout-ms` are hard enforced ceilings. `--estimated-spend-guardrail-usd` (alias `--max-spend-usd`) is an estimated reference guardrail (`costMeasurement: "unknown"`, `billedCostUsd: null`), not a verified provider dollar cap.
- **Target support:** Local live `rf-llm-worker` verified PASS across Bedrock, Gemini, and OpenAI; Edge `async_tool` fails closed (`EDGE_ASYNC_TOOL_UNSUPPORTED`); Cloud (`../../bindings/cloud/`) is **UNVERIFIED** (`wasm-runtime-v1`).
- **Expected startup output:** prints `Mode: LIVE`, worker URL, resolved `provider:model`, sanitized `Credential Source`, and active hard ceilings + spend guardrail; finishes with `qualityScore`, `validJson`, measured provider tokens, `callbackWaitMs`, and `costMeasurement: "unknown"`.
- **Return to mock mode:** omit `--mode live` (or pass `--mode mock --representative`).
- **Troubleshooting:** missing credentials fail closed before execution with `LIVE_LLM_MISSING_CREDENTIALS`; unavailable models return `LIVE_MODEL_ACCESS_ERROR`; rate/quota errors return `LIVE_QUOTA_OR_RATE_LIMIT`; missing/unhealthy worker returns `LIVE_LLM_WORKER_REQUIRED` / `LIVE_LLM_WORKER_UNAVAILABLE`; upstream HTTP `5xx` / timeout halts conservatively (`LIVE_LLM_HALTED`).

## Demonstration Scenarios (All 10 Verified)

| # | Scenario | Runtime Surface | Verified Invariant |
|---|---|---|---|
| 1 | Multi-provider evaluation across all 7 categories | `rippflow dev workflow.yaml` | 21/21 cells evaluated in Rust WASM, scored in TypeScript WASM, `rf-cert-harness verify-model-eval` PASS |
| 2 | Provider HTTP 429 throttling (`mock-alpha`) | `rippflow edge run --db` | Transient 429 returns `ErrorKind::Retryable`; Rippflow retries and completes 7/7 cells |
| 3 | Provider HTTP 503 outage (`mock-beta`) | `rippflow dev workflow.yaml` | All 7 cells automatically fall back to `mock-alpha:meridian-fast-v1` (`fallbackCells == 7`) |
| 4 | Concurrent budget contention | 4 concurrent `rippflow edge run` workers | Atomic host-broker ledger admits 8 and denies 8 under 2,400 micro-USD cap with **0 overshoot** |
| 5 | Budget exhaustion with partial reporting | `rippflow dev workflow.yaml` | Tight 2,800 micro-USD cap completes 15 cells, gracefully skips 6 (`budget_exhausted_skipped`), `partialReport: true`, **0 overshoot** |
| 6 | Post-submission timeout (`timeout_unknown_outcome`) | `rippflow edge run --db` | 2 timed-out cells retain 4,800 micro-USD conservatively (`unknownOutcomeRetainedMicroUsd`), never re-issued blindly |
| 7 | Duplicate result delivery | `rippflow edge run --db` | 10 deliveries for 7 unique cells -> 7 fresh LLM calls, 3 idempotency cache hits, 0 double budget charges, 3 duplicates deduplicated by TypeScript scorer |
| 8 | Worker failure after provider response + SQLite restart | `edge run --db` + `edge recover --db` | Crashes after provider response on shard 4; `edge recover --db` resumes from SQLite checkpoints with strictly 7 total fresh LLM calls & 1 cache hit |
| 9 | Selective rerun of failed evaluations | Two `edge run --db` passes on same `runId` | Only the 2 failed shards are re-executed (`rerunSuffix`); TypeScript scorer merges into a clean 7/7 completed report |
| 10 | Live provider fail-closed guard | `rippflow dev workflow.yaml` | Rejects `LIVE_LLM_DISABLED`, `LIVE_LLM_BUDGET_REQUIRED`, `LIVE_LLM_HOST_CAPABILITY_DENIED`, and disallowed external hosts (`https://api.openai.com`) with 0 broker LLM calls |

## Observed Runtime Notes

- **LocalEngine Fan-Out vs WasmResourceGovernor HTTP Concurrency:** `rippflow dev` dispatches up to 8 concurrent shard workers (`LocalEngine`), while the local `WasmResourceGovernor` enforces a per-tenant active outbound HTTP concurrency ceiling of 4 (`WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED`, `ErrorKind::ResourceExceeded`). Both guests translate transient governor HTTP concurrency backpressure into `ErrorKind::Retryable` while preserving stable idempotency keys, ensuring 21-cell parallel bursts complete deterministically with zero duplicate LLM billing and zero weakening of host governor limits.
- **Cloud Controls vs Embedded Edge:** `rippflow edge validate` / `edge run` fail closed when a workflow declares cloud-only `controls:`. Keeping `workflow.yaml` (full Cloud `controls:` policy) alongside `workflow.json` (embedded Edge/SQLite execution with host-broker `AtomicBudgetLedger`) preserves strict honesty across both execution tiers.
