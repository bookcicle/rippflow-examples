# External `async_tool` (`llm_inference`) Worker Contract

## 1. Architectural Separation of Concerns

All five AI-enabled Rippflow WASM reference applications (`model-evaluation`, `software-engineering-agent`, `insurance-claims`, `equipment-diagnostics`, and `software-supply-chain-security`) separate sandboxed WASM orchestration from external LLM inference:

1. **Sandboxed `wasm-micro` Guests (Deterministic Business Logic & Validation):**
   - Compile to WASI 0.2 Component Model (`rippflow:handler@1.0.0`) under strict `wasm-micro` bounds (32 MiB linear memory, 50M fuel, 5s timeout, `<= 4` outbound HTTP calls, 3,000 ms outbound HTTP cap, 0 filesystem preopens, 0 environment variables).
   - Never hold provider credentials, never call external LLM APIs directly, and never relax `wasm-micro` limits.
   - Prepare structured `llmJobRequest` payloads before inference and strictly validate `llmResult` callback payloads afterward (failing closed on missing objects, `malformedOutput: true`, domain safety violations such as `autonomousActuationPermitted: true`, or identical primary/reviewer models in supply-chain security).
2. **Canonical Logical Workflow Phase (`workflow.yaml`):**
   - Declares a stable logical async tool once:
     ```yaml
     type: async_tool
     tool: llm_inference
     service: llm_inference
     callback:
       required: true
       authenticated: true
       timeout: 120s
       authMode: scoped_token_hmac
     ```
   - Model mode (`mock` vs `live`), provider/model (`bedrock`, `gemini`, `openai`), and execution target (`local`, `edge`, `cloud`) are **independent configuration axes**. Changing any axis requires updating only deployment/handler bindings — **never editing `workflow.yaml` or rebuilding WASM guests**.
3. **Slim Stateless Launcher (`scripts/llm_async_launcher.py`):**
   - Reads Rippflow's `AsyncToolRequest` JSON envelope from stdin (`operationId`, `callbackUrl`, ephemeral HMAC `callbackToken`, `inputs.input`, `inputs.options`).
   - In `RF_LLM_BINDING_MODE=local_mock` (`handlers.json`, strict default): ignores `RF_LLM_WORKER_URL` and all provider credentials; dispatches to `RF_MOCK_LLM_WORKER_URL` (after verifying `/health` reports `mode == "mock"`) or launches a credential-stripped bundled deterministic `rf-llm-worker --mode mock`.
   - In `RF_LLM_BINDING_MODE=external_worker` (`handlers.local-live.json`): requires `RF_LLM_WORKER_URL` pointing to an independently running `rf-llm-worker` process; optionally verifies `mode == "live"` when `RF_LLM_REQUIRE_LIVE_WORKER=1`; **fails closed** (`EXTERNAL_LLM_WORKER_UNAVAILABLE` / `LIVE_WORKER_MODE_MISMATCH`) and **never falls back silently to mock**.
   - Submits `POST {workerUrl}/v1/jobs/submit`, receives immediate HTTP `202 Accepted`, prints `{"outcome":"dispatched"}`, and exits `0` immediately so Rippflow releases active handler capacity (`workerCapacityReleased: true`).
4. **Independent External Worker (`rf-llm-worker`):**
   - Owns provider credentials in host process memory only, long upstream timeouts (default `30,000 ms`, configurable `500..120,000 ms`, completely decoupled from `wasm-micro`'s `3,000 ms` HTTP cap), per-attempt budget accounting, hard request/token ceilings, strict pre-acceptance retry & `5xx`/timeout halt semantics, durable SQLite job deduplication, explicit cancellation, and authenticated `scoped_token_hmac` callback delivery.

---

## 2. Deployment Binding Matrix

| Environment | What `llm_inference` binds to | Binding Artifact | Verification Status |
|---|---|---|---|
| **Local mock (default)** | Bundled deterministic mock worker (`RF_LLM_BINDING_MODE=local_mock`); zero outbound provider calls even when real API keys or AWS SSO sessions exist in the shell | `ai/<app>/handlers.json`, `bindings/local-mock.handlers.json` | **Verified** (7-app smoke + deterministic async CI suite) |
| **Local live** | Independently running `rf-llm-worker --mode live` on the user's machine (`RF_LLM_BINDING_MODE=external_worker` + `RF_LLM_WORKER_URL`); fails closed if unreachable | `ai/<app>/handlers.local-live.json`, `bindings/local-live.handlers.json` | **Verified** (bounded live runs on Bedrock, Gemini, OpenAI) |
| **Connected device / Edge** | Air-gapped deterministic `workflow.offline.json` runs on `rippflow edge run --db` (`0` network, `0` LLM). Embedded Edge does **not** yet support `type: async_tool`, `controls:`, or `rerun_phase` in pinned `rippflow-core` (`src/edge/executor.rs:260`) — fails closed (`EDGE_ASYNC_TOOL_UNSUPPORTED`). | `ai/equipment-diagnostics/workflow.offline.json`, `handlers.offline.json` | **Offline Edge Verified**; **Edge `async_tool` Unsupported (Fail-Closed Gap)** |
| **Rippflow Cloud** | Signed HTTPS dispatch (`external_https`) or asynchronous AWS Lambda (`aws_lambda`, `InvocationType: Event`) bound via `rippflow deploy --bindings` | `bindings/cloud/bindings.external-https.json`, `bindings/cloud/bindings.aws-lambda.json` | **UNVERIFIED** (missing `wasm-runtime-v1` + requires separately authorized cloud acceptance run) |

---

## 3. Wire & State Contracts

### 3.1 Worker HTTP API (`rf-llm-worker`)

| Endpoint | Purpose |
|---|---|
| `GET /health` | Liveness + active `mode` (`mock`/`live`), `liveEnabled`, configured `provider`/`model`, `reviewerProvider`/`reviewerModel`, and `haltedReason`. |
| `GET /v1/worker/config` | Sanitized `ResolvedLlmSummary` (hard ceilings, estimated spend guardrail metadata, credential availability status — zero secrets). |
| `GET /v1/worker/stats` | Counters (`totalSubmits`, `providerSubmissions`, `deduplicatedJobs`, `callbackDeliveries`, `failedJobs`, `cancelledJobs`, `timedOutJobs`), `haltedReason`, `llmStats`, `budgetSnapshot`, and sanitized job list. |
| `GET /v1/worker/jobs/<jobKey>` | Sanitized durable job state and callback delivery telemetry for `<jobKey>`. |
| `POST /v1/jobs/submit` | Accepts Rippflow `AsyncToolRequest` JSON, checks durable SQLite `worker_jobs` table, persists `RUNNING` row, spawns background Tokio task, and returns HTTP `202 Accepted` immediately. |
| `POST /v1/jobs/<jobKey>/cancel` | Aborts in-flight Tokio task (if still running) and marks `worker_jobs.status = 'CANCELLED'`. |

### 3.2 `llmJobRequest` Schema (Emitted by WASM Preparation Phases)

```json
{
  "jobKey": "<runId>:<stable-logical-step-key>",
  "role": "primary | reviewer",
  "taskDomain": "model_eval | swe_plan | swe_patch | swe_review | claims_extract | equipment_diagnose | supply_chain_investigate | supply_chain_review",
  "prompt": "<sanitized task prompt>",
  "systemPrompt": "<optional role system prompt>",
  "iteration": 0,
  "correlationId": "<workflow correlation ID>",
  "maxOutputTokens": 512,
  "context": { "...domain-specific read-only synthetic context..." }
}
```

- In `--mode live`, `rf-llm-worker` resolves `(provider, model)` strictly from operator CLI flags (`--provider`/`--model` for `role: "primary"`, `--reviewer-provider`/`--reviewer-model` for `role: "reviewer"`). Workflows cannot override live provider or model selection.
- In `--mode mock` only, multi-model benchmark matrices (`model-evaluation`) may optionally supply `mockProvider` (must start with `mock-`) and `mockModel`.

### 3.3 Authenticated Callback & `resultPayload` Schema

`rf-llm-worker` POSTs an `AsyncCallbackPayload` to `callbackUrl` carrying the ephemeral `callbackToken` (`scoped_token_hmac`), `tenantId`, `workflowId`, `phaseId`, `iterationId`, `operationId`, `dispatchGeneration`, `expectedIssuedOwnershipEpoch`, and `expectedIssuedCellId`.

On `status: "COMPLETED"`, `resultPayload` merges non-secret `passthrough` fields with:

```json
{
  "schemaVersion": 1,
  "jobKey": "<stable jobKey>",
  "asyncOperationId": "<Rippflow operationId>",
  "deduplicatedFromDurableStore": false,
  "llmResult": {
    "provider": "openai",
    "model": "gpt-4o-mini",
    "mode": "live_openai",
    "role": "primary",
    "responseId": "chatcmpl-...",
    "attemptsUsed": 1,
    "inferenceLatencyMs": 4120,
    "providerLatencyMs": 4118,
    "structuredOutput": { "...parsed JSON..." },
    "text": "...",
    "malformedOutput": false,
    "usage": {
      "promptTokens": 412,
      "completionTokens": 188,
      "totalTokens": 600,
      "costMicroUsd": 265,
      "usageSource": "provider_reported",
      "costMeasurement": "unknown",
      "billedCostUsd": null
    }
  }
}
```

On `status: "FAILED"`, the callback delivers `failureReasonCode` (e.g., `LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME`, `LLM_TIMEOUT_UNKNOWN_OUTCOME`, `LIVE_LLM_REQUEST_CEILING_EXCEEDED`, `JOB_CANCELLED`, `CALLBACK_DEADLINE_EXPIRED`) and a sanitized `failureMessage`.

---

## 4. Security, Budget, Retry & Recovery Invariants

1. **Zero Secret / Token Persistence:**
   - Ephemeral `callbackToken` (`rfacb_v1_*`) exists strictly in worker RAM for the duration of callback delivery. It is **never** written to SQLite (`worker_jobs`), never copied into `passthrough`, never returned by `/v1/worker/stats` or `/v1/worker/jobs/*`, and verified absent from Rippflow `RunReport` JSON.
   - Provider credentials (`OPENAI_API_KEY`, `GOOGLE_GEMINI_API_KEY`, AWS SSO process credentials) are read in host worker memory only and stripped from mock worker child environments.
2. **Per-Attempt Budget Accounting & Honest Cost Labels:**
   - Every upstream submission reserves against `AtomicBudgetLedger` under an attempt-specific key `{op_id}:attempt-{attempt}` using the full rendered prompt + `maxOutputTokens`.
   - **Hard Enforced Ceilings:** `--max-requests` (counts every submitted upstream attempt including retries), `--max-retries` (`0` or `1`), `--max-input-tokens`, `--max-output-tokens`, and `--upstream-timeout-ms`.
   - **Estimated Spend Guardrail (`--estimated-spend-guardrail-usd`, alias `--max-spend-usd`):** Explicitly labeled as an estimated uniform reference-rate guardrail (`costMeasurement: "unknown"`, `billedCostUsd: null`), **not** a verified provider-specific dollar billing cap.
3. **Strict Pre-Acceptance-Only Retries & `5xx`/Timeout Halt:**
   - Automatic retry (`<= 1`) is permitted **only** when non-acceptance before provider billing is established: TCP/TLS connect failure (`reqwest::Error::is_connect()`) or transient non-hard-quota HTTP `429` (where the attempt reservation is released before any retry).
   - **All upstream HTTP `5xx` (`500`, `502`, `503`, `504`) and post-dispatch timeouts/transport errors** are classified as `retryable: false, unknown_billing_outcome: true`: the worker **never retries**, retains the budget reservation conservatively (`UnknownOutcomeRetained`), sets the worker halt latch (`LIVE_LLM_HALTED`), and rejects all subsequent submissions.
4. **Callback Integrity & Durable Restart Recovery:**
   - Invalid HMAC token -> HTTP `403 ASYNC_CALLBACK_UNAUTHORIZED` (recorded in `RunReport.callbackRejections`).
   - Exact duplicate callback -> HTTP `200` with `duplicate: true`; downstream WASM phase executes strictly once.
   - Mutated replay -> HTTP `409 CALLBACK_REPLAY_CONFLICT`.
   - Late callback after `callback.timeout` -> rejected (listener closed or `403 UNKNOWN_OR_EXPIRED_OPERATION`); workflow never revives.
   - Workflow restart after provider completion -> re-submission of the same `jobKey` hits SQLite `worker_jobs` (`status = 'COMPLETED'`), replays the persisted `llmResult` via a fresh authenticated callback with `deduplicatedFromDurableStore: true`, and performs **zero** provider resubmission (`providerSubmissions == 1`).
   - Worker crash mid-flight while a job is `RUNNING` -> re-submission observes durable `RUNNING` state and refuses to resubmit automatically (preventing blind duplicate billing on unknown outcome).

---

## 5. Rippflow Cloud Requirements (Currently UNVERIFIED)

Running these WASM workflows on Rippflow Cloud requires all of the following before certification:
1. Target installation advertising `scoped-deployments-v1`, `scoped-workflow-executions-v1`, **and `wasm-runtime-v1`** (currently unavailable).
2. Bound external worker transport (`external_https` signed HTTPS endpoint or `aws_lambda` with `InvocationType: Event`) configured via `rippflow deploy --bindings` (unverified templates in `bindings/cloud/`).
3. IAM / secret management for the cloud worker (AWS IAM execution role for Bedrock `bedrock:InvokeModel` or Secrets Manager for Gemini/OpenAI — zero secrets in workflow payloads or WASM guests).
4. Authenticated callback ingress reachable from the cloud worker (HTTPS callback URL + `scoped_token_hmac` validation + durable workflow state resume across worker restarts).
5. A separately authorized cloud acceptance test run.
