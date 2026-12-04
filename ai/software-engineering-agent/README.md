# Reference Application 01 — Autonomous Software Engineering Agent

A WASM-first Rippflow enterprise reference application demonstrating an autonomous, bounded, human-governed software engineering workflow over a synthetic Meridian Scientific Python repository (`meridian-calibrator`, task `ENG-4021`).

All workflow-owned orchestration logic compiles to a single portable **WASI 0.2 Component Model** artifact (`dist/handler.wasm`, Rust `wasm32-wasip2`, 218 KiB) targeting the frozen `rippflow:handler@1.0.0` (`world rippflow-handler`) contract under strict `wasm-micro` sandbox caps.

---

## Architecture & Security Boundaries

```mermaid
flowchart LR
    A[prepare-plan<br/>WASM wasm-micro] --> B[llm-plan<br/>async_tool · llm_inference]
    B --> C[prepare-patch<br/>WASM wasm-micro]
    C --> D[llm-patch<br/>async_tool · llm_inference]
    D --> E[apply-and-test<br/>WASM wasm-micro]
    E -- "outcome: rework (max_loops: 3)" --> C
    E -- "outcome: completed" --> F[llm-review<br/>async_tool · llm_inference]
    F --> G[publish-review-draft<br/>WASM wasm-micro]
    G --> H[human-approval-gate<br/>async_tool · HMAC callback]
    H -- "COMPLETED (approved)" --> I[finalize-after-approval<br/>WASM wasm-micro · terminal]
    H -. "FAILED (rejected/cancelled)" .-> X[Terminated · No Package]
```

### Strict `wasm-micro` Isolation & External `llm_inference` Async Worker
- **Artifact:** `dist/handler.wasm` (`222,804` bytes), pinned in `handlers.json` and `handlers.local-live.json` via `wasmSha256: 67e242db3005e2b604e40e93b90f6c74fee347c73b7658f48e95796d1bf28610`.
- **Hard Sandbox Limits:** 32 MiB linear memory, 50M fuel, 5,000 ms timeout, 64 host calls, 256 KiB I/O, **max 4 outbound HTTP calls per invocation** (each phase issues strictly 1–3 calls), 64 KiB request / 256 KiB response body, 3,000 ms HTTP timeout, **0 filesystem preopens**, **0 env vars**.
- **External `async_tool` (`tool: llm_inference`, `service: llm_inference`):** All three LLM inference stages (`llm-plan`, `llm-patch`, `llm-review`) declare the stable logical `llm_inference` async tool in canonical [`workflow.yaml`](workflow.yaml). Switching between deterministic local mock (`handlers.json`), local live (`handlers.local-live.json` + `rf-llm-worker`), and Cloud binding templates (`../../bindings/cloud/`, **UNVERIFIED**) requires **zero edits** to `workflow.yaml` or `dist/handler.wasm`. Because the external worker runs provider HTTP calls off-guest and resumes via Rippflow's authenticated `scoped_token_hmac` callback (`workerCapacityReleased: true`), long live code-generation calls (e.g., OpenAI `gpt-4o-mini` `llm-patch` at `3,356 ms`) complete cleanly without colliding with `wasm-micro`'s 3,000 ms outbound HTTP cap.
- **Authorized Host Capability Broker (`rf-broker`):** Every non-LLM external interaction (repository inspection, patching, test execution, artifact persistence, approval status) flows exclusively through `rippflow:handler/host@1.0.0::http-invoke` to `127.0.0.1` (`allowedHosts: ["127.0.0.1"]`).
- **Authorized Tool Boundary:** The host broker isolates a copy of the synthetic `meridian-calibrator` repository per run and enforces fail-closed HTTP 403 `UNAUTHORIZED_TOOL_OPERATION` on:
  - path traversal or absolute paths on inspection (e.g., `../../etc/passwd`),
  - patch writes outside `src/` or `tests/` (e.g., `README.md`),
  - non-allowlisted test commands (only `python_unittest` is permitted).
- **Authenticated Human Approval Gate (`type: async_tool`):** `human-approval-gate` suspends with `workerCapacityReleased: true` until an external reviewer posts an approval decision. `scripts/approval_gate_adapter.py` is a thin local callback bridge (zero business logic) that delivers Rippflow's scoped HMAC-authenticated `AsyncCallbackPayload` (`rfacb_v1_*`, never logged or exposed in reports).

---

## Files

| Path | Purpose |
|---|---|
| `guest/` | Rust `wasm32-wasip2` guest crate (`wit/rippflow-handler-1.0.0.wit`, `src/lib.rs`, native unit tests incl. fail-closed LLM callback validation) |
| `dist/handler.wasm` | Compiled & validated WASI 0.2 component artifact (`222,804` bytes) |
| `workflow.yaml` | Canonical Studio-compatible 9-phase workflow with `controls:`, `rerun_phase` rework loop, `tool: llm_inference` (`llm-plan`, `llm-patch`, `llm-review`), and `human-approval-gate` |
| `workflow.json` | Legacy inline-broker variant retained for embedded broker-fault injection scenarios (S3/S4) |
| `workflow.edge.json` | Embedded Edge DAG variant (no `controls`/`rerun_phase`/`async_tool`) for SQLite WAL crash-recovery (`edge run/recover --db`) |
| `handlers.json` | Default local mock manifest: pinned `wasmSha256`, strict `wasm-micro` capability grants, and bundled deterministic `llm_inference` mock launcher |
| `handlers.local-live.json` | Local live manifest: identical pinned `wasmSha256` + `external_worker` `llm_inference` binding (`RF_LLM_WORKER_URL`, fails closed without silent mock fallback) |
| `scripts/approval_gate_adapter.py` | Local `async_tool` callback bridge for `human-approval-gate` |
| `tests/run_scenarios.py` | Complete validation + 9-scenario end-to-end, failure-injection, crash-recovery & `rf-cert-harness` verification suite |
| `benchmark.json` | Measured local & Edge latencies, Wasmtime compile latency, hardware specs |
| `cloud-deployment.md` | Cloud IAM role connection & staged deployment specification |

---

## Workflow Stages & Wire Contracts

1. **`analyze-and-plan` (`swe-agent-wasm`):**
   - `POST /v1/swe/inspect` (inspects `task.json`, `src/calibrator.py`, `tests/test_calibrator.py`; 403 -> non-retryable `UNAUTHORIZED_TOOL_OPERATION`).
   - `POST /v1/llm/invoke` (`taskDomain: "swe_plan"`, durable `idempotencyKey: "{runId}:swe-plan"` so crash recovery hits the provider idempotency cache without repeating a completed LLM call).
2. **`generate-and-patch` (`swe-agent-wasm`):**
   - Uses `iteration = ctx.metadata.loop_count`.
   - `POST /v1/llm/invoke` (`taskDomain: "swe_patch"`, `idempotencyKey: "{runId}:swe-patch:{iteration}"`, passing `simulatePartialFirstAttempt` and `priorTestFailure`). Maps HTTP 402 -> permanent `BUDGET_EXHAUSTED`, HTTP 429 -> retryable `LLM_RATE_LIMITED` (with `retryAfterMs`).
   - `POST /v1/swe/apply-patch` (403 -> permanent `UNAUTHORIZED_TOOL_OPERATION`).
3. **`execute-tests-and-verify` (`swe-agent-wasm`):**
   - `POST /v1/swe/run-tests` (`tool: testTool`, default `"python_unittest"`).
   - Returns outcome `"rework"` on test failure (triggering `rerun_phase: generate-and-patch`, `max_loops: 3` with `priorTestFailure`), or `"completed"` when all tests pass.
4. **`generate-code-review` (`swe-agent-wasm`):**
   - `POST /v1/llm/invoke` (`taskDomain: "swe_review"`, `idempotencyKey: "{runId}:swe-review"`).
   - `POST /v1/artifacts/write-json` -> writes `swe-review-draft.json`.
5. **`human-approval-gate` (`swe-approval-gate`, `type: async_tool`):**
   - Suspends execution (`async_tool_suspended`, `workerCapacityReleased: true`) awaiting an authenticated `scoped_token_hmac` callback.
   - Approves via `status: "COMPLETED"` or fails closed via `status: "FAILED"` (`APPROVAL_CANCELLED` / `APPROVAL_REJECTED`).
6. **`finalize-after-approval` (`swe-agent-wasm`, `terminal: true`):**
   - `GET /v1/approvals/status?gateId={approvalGateId}` -> cross-checks broker record and callback approval; fails closed with `APPROVAL_REQUIRED` or `APPROVAL_REJECTED`.
   - `POST /v1/artifacts/write-json` -> writes `swe-final-package.json` verified independently by `rf-cert-harness verify-swe`.

---

## Operator / Developer Journey

### 1. Build, Unit-Test & Validate the WASM Component

```bash
cd ai/software-engineering-agent/guest
cargo test
rippflow wasm build --out ../dist/handler.wasm --json
cd ..
rippflow wasm validate dist/handler.wasm --json
```

### 2. Validate Workflows, Declarative Controls Policy & Handler Manifest

```bash
cd ai/software-engineering-agent
rippflow validate workflow.yaml --json
rippflow validate workflow.json --json
rippflow controls validate workflow.yaml --json
rippflow controls evaluate --dry-run workflow.yaml --json
rippflow edge validate --workflow-def workflow.edge.json --handlers handlers.json --json
rippflow doctor --handlers handlers.json
```

### 3. Run the Full 9-Scenario Certification & Failure-Injection Suite (Default Mock Mode)

```bash
python3 ai/software-engineering-agent/tests/run_scenarios.py
# Or from repository root:
scripts/rf-examples run software-engineering-agent
scripts/rf-examples run software-engineering-agent --representative
```

### 4. Run with a real model

Mock mode is strictly the default and never auto-switches when credentials exist. Live mode executes canonical [`workflow.yaml`](workflow.yaml) with [`handlers.local-live.json`](handlers.local-live.json) so `llm-plan`, `llm-patch`, and `llm-review` dispatch to an external `rf-llm-worker` process and resume via Rippflow's authenticated `scoped_token_hmac` callback — retaining the isolated repo tool boundary, `python3 -m unittest` verification, and authenticated `human-approval-gate`:

```bash
# Option A — Two-terminal independent worker (recommended: worker outlives launcher invocations)
# Terminal 1 (requires OPENAI_API_KEY):
./shared/target/release/rf-llm-worker \
  --listen 127.0.0.1:49200 --mode live \
  --provider openai --model gpt-4o-mini \
  --max-requests 5 --max-retries 1 --max-output-tokens 768 \
  --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.25

# Terminal 2:
scripts/rf-examples run software-engineering-agent --mode live \
  --provider openai --model gpt-4o-mini \
  --worker-url http://127.0.0.1:49200

# Option B — Single-command managed local live worker (verified PASS with OpenAI gpt-4o-mini):
scripts/rf-examples run software-engineering-agent --mode live \
  --provider openai --model gpt-4o-mini \
  --max-requests 5 --max-retries 1 --max-output-tokens 768 \
  --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.25

# Google Gemini or AWS Bedrock (supported via same workflow.yaml + handlers.local-live.json;
# pass --provider gemini --model gemini-2.5-flash-lite or --provider bedrock --model us.amazon.nova-micro-v1:0 --aws-profile <profile> --aws-region us-east-1)
```

- **Verified async callback result (`openai:gpt-4o-mini` PASS):** Offloading inference to `rf-llm-worker` unblocked OpenAI on full-file patch generation (`llm-plan` `1,977 ms`, **`llm-patch` `3,356 ms`** — cleanly exceeding `wasm-micro`'s 3,000 ms inline HTTP cap — `llm-review` `1,711 ms`, `human-approval-gate` `69 ms`, 4 async suspensions with `workerCapacityReleased: true`, `python3 -m unittest` + `rf-cert-harness verify-swe` **PASS**).
- **Hard ceilings vs. estimated spend guardrail:** `--max-requests` (per upstream attempt), `--max-retries` (`<= 1`, pre-acceptance only; upstream HTTP `5xx` and timeouts halt without retry), `--max-input-tokens`, `--max-output-tokens`, and `--upstream-timeout-ms` are hard enforced ceilings. `--estimated-spend-guardrail-usd` (alias `--max-spend-usd`) is an estimated uniform reference guardrail (`costMeasurement: "unknown"`, `billedCostUsd: null`), not a verified provider billing cap.
- **Target support:** Local live `rf-llm-worker` is verified PASS (`openai:gpt-4o-mini`); Edge `async_tool` fails closed (`EDGE_ASYNC_TOOL_UNSUPPORTED`); Cloud (`../../bindings/cloud/`) is **UNVERIFIED** (`wasm-runtime-v1`).
- **Return to mock mode:** omit `--mode live` (or pass `--mode mock --representative`).
- **Troubleshooting:** `LIVE_LLM_MISSING_CREDENTIALS` indicates missing API key/SSO session; `LIVE_MODEL_ACCESS_ERROR` indicates unavailable model; `LIVE_LLM_WORKER_REQUIRED` / `LIVE_LLM_WORKER_UNAVAILABLE` indicates `RF_LLM_WORKER_URL` is unset or unreachable; `LIVE_LLM_HALTED` indicates an upstream HTTP `5xx` or post-dispatch timeout conservatively halted retries to prevent double billing.

---

## Certified Demonstration Scenarios (9/9 PASS)

All 9 scenarios execute against the real `rippflow` CLI, Wasmtime `49.0.7` (`wasm-micro`), SQLite WAL checkpoints, `local_async` HMAC callback ingress, `rf-broker`, and independent `rf-cert-harness verify-swe` (using isolated `/tmp` scratch directories and synthetic Meridian Scientific data only):

| # | Scenario | Verified Invariant |
|---|---|---|
| 1 | Happy path + human approval | Suspends at `human-approval-gate` (`workerCapacityReleased: true`), zero leaked `rfacb_v1_` tokens, passes independent `python3 -m unittest` & `rf-cert-harness verify-swe` |
| 2 | Test failure + self-correction | `simulatePartialFirstAttempt: true` fails `test_clamps_non_negative` on `loop=0` (`rework`), adds `max(0.0, ...)` clamp on `loop=1` (`completed`), passes `verify-swe` |
| 3 | LLM HTTP 429 rate limiting | Injected `Http429RateLimit` fires on hit 1 of `swe_patch`, Rippflow schedules retry cleanly, budget reservation released & reconciled cleanly, passes `verify-swe` |
| 4 | Hard budget exhaustion | Tight ceiling (250 µUSD) admits `swe_plan` (72 µUSD committed), denies `swe_patch` with permanent `BUDGET_EXHAUSTED`, zero ceiling overshoot, no final package |
| 5 | Worker crash after LLM call | `edge run --db` terminates after `swe_plan` succeeds & before SQLite commit; `edge recover --db` hits `totalIdempotencyCacheHits: 1` (`swe_plan` fresh calls == 1), passes `verify-swe` |
| 6 | Runtime restart during approval wait | `edge run --db` durably checkpoints 4 phases and stops with `APPROVAL_REQUIRED`; after approval arrives, `edge recover --db` restores all 4 checkpoints (0 repeated LLM calls) and finalizes |
| 7 | Duplicate approval callbacks | Deduplicated at `rf-broker` (`duplicateCallback: true`) AND Rippflow `local_async` ingress (exact duplicate -> 200 `duplicate: true`, mutated replay -> 409 `CALLBACK_REPLAY_CONFLICT`, forged token -> 403 `ASYNC_CALLBACK_UNAUTHORIZED`); `finalize-after-approval` runs strictly once |
| 8 | Explicit cancellation | Both `decision: "cancelled"` (`APPROVAL_CANCELLED`) and live `SIGTERM` during `async_tool_suspended` (`status: "cancelled"`, rc 130) terminate cleanly with zero final package |
| 9 | Unauthorized tool rejection | `rm_rf_shell`, `../../etc/passwd`, and patching `README.md` outside `src/`/`tests/` all fail closed with HTTP 403 `UNAUTHORIZED_TOOL_OPERATION` (`rejectedOperations: 3`) |
